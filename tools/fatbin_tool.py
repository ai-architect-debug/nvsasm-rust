#!/usr/bin/env python3
"""Bounded ELF fatbin extraction and NVIDIA-tool conversion (standard library only)."""
from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import re
import shutil
import stat
import struct
import subprocess
import sys
import tempfile
import threading

MAX_INPUT = 1 << 30
MAX_BLOB = 512 << 20
MAX_SECTIONS = 16384
MAX_IMAGES = 4096
MAX_NAMES = 1 << 20
MAX_TOOL_OUTPUT = 1 << 20
CHUNK = 1 << 20
FAT_MAGIC = 0xBA55ED50
FAT_SECTIONS = frozenset((".nv_fatbin", "__nv_fatbin", ".nv_relfatbin", "__nv_relfatbin"))
ELF_HEADER = struct.Struct("<16sHHIQQQIHHHHHH")
SECTION_HEADER = struct.Struct("<IIQQQQIIQQ")
PROGRAM_HEADER = struct.Struct("<IIQQQQQQ")
FAT_HEADER = struct.Struct("<IHHQ")
# Exact observed ptxas 12.8.93 headers, not a general suffix-bit specification.
# Evidence: corpus/cuda128-elf-abi.json. Unknown flags require an explicit target.
OBSERVED_TARGETS = {
    (0x33, 7, 0x00500550): "sm_80",
    (0x33, 7, 0x00560556): "sm_86",
    (0x33, 7, 0x005A055A): "sm_90",
    (0x33, 7, 0x005A0D5A): "sm_90a",
    (0x41, 8, 0x06006402): "sm_100",
    (0x41, 8, 0x0600640A): "sm_100a",
    (0x41, 8, 0x06007802): "sm_120",
    (0x41, 8, 0x0600780A): "sm_120a",
}


class FormatError(ValueError):
    """Malformed, unsupported, or ambiguous input; never silently guess."""


class ToolError(RuntimeError):
    """An external tool failed or violated the adapter's contract."""


class CheckedFile:
    def __init__(self, path: Path, limit: int = MAX_INPUT):
        self.path = Path(path)
        if not stat.S_ISREG(self.path.lstat().st_mode):
            raise FormatError("input must be a regular file, not a symlink or special file")
        flags = (os.O_RDONLY | getattr(os, "O_BINARY", 0) | getattr(os, "O_NOFOLLOW", 0)
                 | getattr(os, "O_NONBLOCK", 0))
        self.file = os.fdopen(os.open(self.path, flags), "rb")
        self.original_stat = os.fstat(self.file.fileno())
        self.size = self.original_stat.st_size
        if not stat.S_ISREG(self.original_stat.st_mode) or not 0 < self.size <= limit:
            self.file.close()
            raise FormatError(f"expected a nonempty regular file of at most {limit} bytes")

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.file.close()

    def check_range(self, offset: int, size: int):
        if offset < 0 or size < 0 or offset > self.size or size > self.size - offset:
            raise FormatError(f"file range outside input: offset={offset}, size={size}")

    def read(self, offset: int, size: int) -> bytes:
        self.check_range(offset, size)
        if size > CHUNK:
            raise FormatError("single read exceeds bound")
        self.file.seek(offset)
        data = self.file.read(size)
        if len(data) != size:
            raise FormatError("file changed or was truncated during read")
        return data

    def copy(self, offset: int, size: int, destination: Path) -> dict:
        self.check_range(offset, size)
        digest = hashlib.sha256()
        with destination.open("xb") as output:
            end = offset + size
            while offset < end:
                data = self.read(offset, min(CHUNK, end - offset))
                output.write(data)
                digest.update(data)
                offset += len(data)
        return {"size": size, "sha256": digest.hexdigest()}

    def check_unchanged(self):
        now = os.fstat(self.file.fileno())
        before = self.original_stat
        if (now.st_size, now.st_mtime_ns, now.st_ctime_ns) != (
            before.st_size, before.st_mtime_ns, before.st_ctime_ns
        ):
            raise FormatError("input changed while it was being snapshotted")


def parse_elf(source: CheckedFile, kind: str) -> dict:
    values = ELF_HEADER.unpack(source.read(0, ELF_HEADER.size))
    (ident, elf_type, machine, version, _entry, phoff, shoff, flags,
     ehsize, phentsize, phnum, shentsize, shnum, shstrndx) = values
    if ident[:7] != b"\x7fELF\x02\x01\x01" or ehsize != 64:
        raise FormatError("only ELF64 little-endian ident version 1 with a 64-byte header is supported")
    if kind == "shared":
        if version != 1:
            raise FormatError("host ELF header e_version must be 1")
        if (elf_type, machine) != (3, 62) or ident[7] not in (0, 3) or ident[8] != 0:
            raise FormatError("expected a standard x86_64 ELF shared library (ET_DYN)")
    elif kind == "cubin":
        if machine != 190 or elf_type not in (1, 2):
            raise FormatError("expected a CUDA cubin ELF (EM_CUDA, ET_REL or ET_EXEC)")
    else:
        raise ValueError("unknown ELF kind")
    if not 1 <= shnum <= MAX_SECTIONS or shentsize != 64 or not 0 < shstrndx < shnum:
        raise FormatError("missing, excessive, extended, or unsupported ELF section table")
    source.check_range(shoff, shnum * shentsize)
    occupied = [(0, 64, "ELF header", False), (shoff, shoff + shnum * 64, "section table", False)]
    if phnum:
        if phnum == 0xFFFF or phnum > MAX_SECTIONS or phentsize != 56:
            raise FormatError("unsupported ELF program table")
        source.check_range(phoff, phnum * phentsize)
        occupied.append((phoff, phoff + phnum * phentsize, "program table", False))
        for index in range(phnum):
            program = PROGRAM_HEADER.unpack(source.read(phoff + index * 56, 56))
            source.check_range(program[2], program[5])
    raw_sections = [SECTION_HEADER.unpack(source.read(shoff + index * 64, 64))
                    for index in range(shnum)]
    if any(raw_sections[0]):
        raise FormatError("nonzero null section / extended ELF numbering is unsupported")
    names_header = raw_sections[shstrndx]
    if names_header[1] != 3 or names_header[2] & 0x800 or not 1 <= names_header[5] <= MAX_NAMES:
        raise FormatError("invalid or oversized section-name string table")
    names = source.read(names_header[4], names_header[5])
    if names[0] != 0 or names[-1] != 0:
        raise FormatError("section-name string table is not NUL terminated")
    sections = []
    for index, row in enumerate(raw_sections):
        name_offset, section_type, section_flags, _address, offset, size, _link, _info, align, _entsize = row
        if name_offset >= len(names):
            raise FormatError("section name offset outside string table")
        name_end = names.find(b"\0", name_offset, min(name_offset + 257, len(names)))
        if name_end < 0:
            raise FormatError("section name is unterminated or longer than 256 bytes")
        try:
            name = names[name_offset:name_end].decode("ascii")
        except UnicodeDecodeError as exc:
            raise FormatError("non-ASCII section names are unsupported") from exc
        if align and align & (align - 1):
            raise FormatError("ELF section alignment is not a power of two")
        if section_type != 8:  # SHT_NOBITS does not own file bytes.
            source.check_range(offset, size)
            if index and size:
                occupied.append((offset, offset + size, f"section {index}", not bool(section_flags & 4)))
        sections.append({"index": index, "name": name, "type": section_type,
                         "flags": section_flags, "offset": offset, "size": size})
    occupied.sort()
    for previous, current in zip(occupied, occupied[1:]):
        if current[0] < previous[1]:
            # CUDA ABI 8 can expose .nv.constant3 and .nv.merc.nv.constant.user
            # as exact aliases. Never permit partial/code/header/table overlaps.
            if kind == "cubin" and previous[:2] == current[:2] and previous[3] and current[3]:
                continue
            raise FormatError(f"overlapping ELF file ranges: {previous[2]} and {current[2]}")
    # CUDA's e_version is toolchain-specific (e.g. 111), unlike host ELF v1.
    result = {"kind": kind, "osabi": ident[7], "abi_version": ident[8], "elf_version": version,
              "elf_flags": f"0x{flags:08x}", "sections": sections}
    if kind == "cubin":
        if (ident[7], ident[8]) == (0x33, 7):
            sm = flags & 0xFF
            valid_sm = 10 <= sm < 100
        elif (ident[7], ident[8]) == (0x41, 8):
            sm = (flags >> 8) & 0xFF
            valid_sm = 100 <= sm <= 255
        else:
            raise FormatError("unsupported CUDA ELF OSABI/version; require (0x33,7) or (0x41,8)")
        if not valid_sm:
            raise FormatError("invalid SM generation for the CUDA ELF ABI")
        result.update(sm=sm, observed_target=OBSERVED_TARGETS.get((ident[7], ident[8], flags)))
    return result


def cubin_target(elf: dict, requested: str | None) -> tuple[str, str]:
    observed = elf["observed_target"]
    if requested is None:
        if observed is None:
            raise FormatError("unrecognized CUDA ELF flags; supply --target sm_NN[a/f] explicitly")
        return observed, "exact-observed-header"
    match = re.fullmatch(r"sm_([1-9][0-9]{1,2})([af]?)", requested)
    if not match or int(match[1]) != elf["sm"]:
        raise FormatError("--target must use sm_NN[a/f] and match the cubin's ELF SM generation")
    if observed and requested != observed:
        raise FormatError(f"--target conflicts with observed cubin target {observed}; suffix cannot be dropped")
    return requested, "exact-observed-header" if observed else "explicit-generation-only"


def fatbin_regions(source: CheckedFile, offset: int, size: int) -> list[dict]:
    """Read only known outer v1/16-byte headers; payloads are opaque, including compression."""
    source.check_range(offset, size)
    end = offset + size
    cursor = offset
    regions = []
    while cursor < end:
        if len(regions) >= MAX_IMAGES:
            raise FormatError("too many embedded fatbin containers")
        if end - cursor < FAT_HEADER.size:
            raise FormatError("truncated fatbin header or unexplained section trailing bytes")
        magic, version, header_size, payload_size = FAT_HEADER.unpack(source.read(cursor, 16))
        if magic != FAT_MAGIC or version != 1 or header_size != 16:
            raise FormatError("expected fatbin magic 0xba55ed50, version 1, header size 16; no byte scanning")
        total = header_size + payload_size
        if payload_size == 0 or total > MAX_BLOB or total > end - cursor:
            raise FormatError("empty, oversized, or truncated fatbin container")
        regions.append({"offset": cursor, "size": total, "version": version,
                        "header_size": header_size, "payload_size": payload_size})
        cursor += total
        if cursor == end:
            break
        padding = (- (cursor - offset)) % 8
        if padding:
            if padding > end - cursor or source.read(cursor, padding) != bytes(padding):
                raise FormatError("invalid fatbin alignment padding")
            cursor += padding
    if not regions:
        raise FormatError("no fatbin containers in the selected range")
    return regions


def raw_fatbin(source: CheckedFile) -> dict:
    regions = fatbin_regions(source, 0, source.size)
    if len(regions) != 1 or regions[0]["size"] != source.size:
        raise FormatError("standalone fatbin must contain exactly one container with no trailing bytes")
    return regions[0]


def embedded_fatbins(source: CheckedFile, elf: dict) -> list[dict]:
    regions = []
    for section in elf["sections"]:
        if section["name"] not in FAT_SECTIONS:
            continue
        if section["type"] != 1 or section["flags"] & 0x800 or not section["size"]:
            raise FormatError("fatbin section must be nonempty, uncompressed SHT_PROGBITS")
        for region in fatbin_regions(source, section["offset"], section["size"]):
            regions.append(dict(region, section_index=section["index"], section_name=section["name"]))
            if len(regions) > MAX_IMAGES:
                raise FormatError("too many embedded fatbins across sections")
    if not regions:
        raise FormatError("no supported raw fatbin section; use extract-cubin for NVIDIA-assisted cubin extraction")
    return regions


def run_tool(executable: str, arguments: list[str], cwd: Path, timeout: float) -> str:
    """Bound merged output while draining it; never use a shell or inherited stdin."""
    environment = dict(os.environ, LC_ALL="C", LANG="C")
    process = subprocess.Popen([executable, *arguments], cwd=cwd, stdin=subprocess.DEVNULL,
                               stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                               shell=False, env=environment)
    chunks = []
    too_large = threading.Event()
    read_failed = threading.Event()

    def drain():
        count = 0
        try:
            while True:
                data = process.stdout.read(65536)
                if not data:
                    break
                count += len(data)
                if count > MAX_TOOL_OUTPUT:
                    too_large.set()
                    process.kill()
                    break
                chunks.append(data)
        except (OSError, ValueError):
            read_failed.set()
        finally:
            process.stdout.close()

    reader = threading.Thread(target=drain, daemon=True)
    reader.start()
    try:
        process.wait(timeout=timeout)
    except subprocess.TimeoutExpired as exc:
        process.kill()
        process.wait()
        reader.join(timeout=1)
        raise ToolError(f"{Path(executable).name} exceeded timeout ({timeout:g}s)") from exc
    reader.join(timeout=1)
    if reader.is_alive():
        raise ToolError("external tool left its output pipe open")
    if too_large.is_set():
        raise ToolError("external tool output exceeded 1 MiB")
    if read_failed.is_set():
        raise ToolError("could not read external tool output")
    output = b"".join(chunks).decode("utf-8", errors="replace")
    if process.returncode:
        raise ToolError(f"{Path(executable).name} exited {process.returncode}: {output[-4096:]}")
    return output


def resolve_tool(value: str) -> str:
    located = shutil.which(value)
    if not located:
        raise ToolError(f"NVIDIA executable not found: {value}")
    return str(Path(located).resolve(strict=True))


class NvidiaTool:
    def __init__(self, value: str, required_options: tuple[str, ...], cwd: Path, timeout: float):
        self.executable = resolve_tool(value)
        self.cwd = cwd
        self.timeout = timeout
        self.commands = []
        help_text = self.call(["--help"])
        for option in required_options:
            if not self.has_option(help_text, option):
                raise ToolError(f"tool --help does not advertise required option {option}")
        self.help_text = help_text

    @staticmethod
    def has_option(help_text: str, option: str) -> bool:
        return re.search(r"(?<![\w-])" + re.escape(option) + r"(?=[\s,()=]|$)", help_text) is not None

    def call(self, arguments: list[str]) -> str:
        result = run_tool(self.executable, arguments, self.cwd, self.timeout)
        self.commands.append({"arguments": arguments, "output_sha256": hashlib.sha256(result.encode()).hexdigest()})
        return result

    def inventory(self) -> dict:
        return {"executable": self.executable, "commands": self.commands,
                "help_sha256": hashlib.sha256(self.help_text.encode()).hexdigest()}


def listed_cubins(text: str) -> list[str]:
    names = []
    indices = set()
    folded = set()
    for line in text.splitlines():
        if not line.strip():
            continue
        match = re.fullmatch(r"\s*ELF file\s+([0-9]{1,6}):\s+([A-Za-z0-9][A-Za-z0-9_.-]{0,199}\.cubin)\s*", line)
        if not match:
            raise ToolError("unsupported or unsafe cuobjdump --list-elf output")
        number, name = int(match[1]), match[2]
        stem = name.split(".", 1)[0].upper()
        reserved = stem in {"CON", "PRN", "AUX", "NUL", *(f"COM{i}" for i in range(10)), *(f"LPT{i}" for i in range(10))}
        if (number < 1 or number in indices or name.casefold() in folded or ".." in name
                or reserved or name in ("input.cubin", "input.bin")):
            raise ToolError("ambiguous or unsafe extracted cubin filename")
        names.append(name)
        indices.add(number)
        folded.add(name.casefold())
        if len(names) > MAX_IMAGES:
            raise ToolError("too many listed cubins")
    if not names:
        raise ToolError("cuobjdump listed no cubins (the input may contain only PTX)")
    return names


def compact_elf(elf: dict) -> dict:
    return {key: value for key, value in elf.items() if key != "sections"}


def extract_raw(source: CheckedFile, output: Path, manifest: dict):
    elf = parse_elf(source, "shared")
    regions = embedded_fatbins(source, elf)
    manifest["input"]["format"] = compact_elf(elf)
    for index, region in enumerate(regions):
        name = f"fatbin_{index:04d}.fatbin"
        metadata = source.copy(region["offset"], region["size"], output / name)
        manifest["outputs"].append(dict(region, file=name, kind="raw-fatbin", sha256=metadata["sha256"]))


def extract_cubins(source: CheckedFile, output: Path, work: Path, manifest: dict, tool_path: str, timeout: float):
    if source.read(0, min(4, source.size)) == b"\x7fELF":
        manifest["input"]["format"] = compact_elf(parse_elf(source, "shared"))
    else:
        manifest["input"]["format"] = dict(raw_fatbin(source), kind="raw-fatbin")
    tool = NvidiaTool(tool_path, ("--list-elf", "--extract-elf"), work, timeout)
    names = listed_cubins(tool.call(["--list-elf", "input.bin"]))
    # Preflight tool-generated names BEFORE it writes. The snapshot is immutable to
    # the caller, so list and extract see the same input. Only trusted NVIDIA tools
    # are supported; this directory is not an OS sandbox for a malicious parser.
    tool.call(["--extract-elf", "all", "input.bin"])
    actual = set()
    with os.scandir(work) as entries:
        for entry in entries:
            if len(actual) >= MAX_IMAGES + 1:
                raise ToolError("too many files produced by cuobjdump")
            if entry.is_symlink() or not entry.is_file(follow_symlinks=False):
                raise ToolError("cuobjdump produced a symlink or non-regular file")
            actual.add(entry.name)
    if actual != {"input.bin", *names}:
        raise ToolError("cuobjdump extraction files disagree with its preflight inventory")
    validated = []
    total = 0
    for name in names:
        with CheckedFile(work / name, MAX_BLOB) as cubin:
            total += cubin.size
            if total > MAX_INPUT:
                raise ToolError("total extracted cubin size exceeds 1 GiB")
            validated.append(compact_elf(parse_elf(cubin, "cubin")))
    for index, (name, elf) in enumerate(zip(names, validated)):
        output_name = f"cubin_{index:04d}.cubin"
        with CheckedFile(work / name, MAX_BLOB) as cubin:
            metadata = cubin.copy(0, cubin.size, output / output_name)
        manifest["outputs"].append(dict(metadata, file=output_name, kind="cubin", tool_name=name, elf=elf))
    manifest["tool"] = tool.inventory()


def create_fatbin(source: CheckedFile, output: Path, work: Path, manifest: dict,
                  tool_path: str, timeout: float, requested_target: str | None):
    elf = parse_elf(source, "cubin")
    target, validation = cubin_target(elf, requested_target)
    manifest["input"]["format"] = compact_elf(elf)
    manifest.update(target=target, target_validation=validation)
    tool = NvidiaTool(tool_path, ("--create", "--image"), work, timeout)
    bits_option = next((option for option in ("--64", "-64") if tool.has_option(tool.help_text, option)), None)
    if not bits_option or not all(word in tool.help_text.lower() for word in ("profile", "file")):
        raise ToolError("fatbinary --help must advertise 64-bit mode and profile/file image syntax")
    # Fixed local basenames prevent commas or option-looking input paths from
    # becoming fields in fatbinary's image specification. No ELF flags are changed.
    tool.call([bits_option, "--create", "created.fatbin", f"--image=profile={target},file=input.bin"])
    with CheckedFile(work / "created.fatbin", MAX_BLOB) as result:
        region = raw_fatbin(result)
        metadata = result.copy(0, result.size, output / "output.fatbin")
    manifest["outputs"].append(dict(metadata, file="output.fatbin", kind="raw-fatbin",
                                    version=region["version"], header_size=region["header_size"],
                                    payload_size=region["payload_size"]))
    manifest["tool"] = tool.inventory()


def timeout_value(text: str) -> float:
    try:
        value = float(text)
    except ValueError as exc:
        raise argparse.ArgumentTypeError("timeout must be a number") from exc
    if not math.isfinite(value) or not 0 < value <= 600:
        raise argparse.ArgumentTypeError("timeout must be greater than zero and at most 600 seconds")
    return value


def make_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    for name, description in (
        ("extract-fatbin", "copy raw fatbin containers from named sections of an x86_64 ELF .so"),
        ("extract-cubin", "use NVIDIA cuobjdump to extract cubins from a fatbin or ELF .so"),
        ("create-fatbin", "use NVIDIA fatbinary to wrap one cubin without modifying its bytes"),
    ):
        command = commands.add_parser(name, help=description, description=description)
        command.add_argument("input", type=Path)
        command.add_argument("--output-dir", type=Path, required=True, help="new directory; even an existing empty directory is refused")
        if name != "extract-fatbin":
            command.add_argument("--timeout", type=timeout_value, default=60.0, help="seconds per tool invocation, maximum 600 (default 60)")
        if name == "extract-cubin":
            command.add_argument("--cuobjdump", default="cuobjdump", help="trusted NVIDIA cuobjdump executable")
        if name == "create-fatbin":
            command.add_argument("--fatbinary", default="fatbinary", help="trusted NVIDIA fatbinary executable")
            command.add_argument("--target", help="sm_NN[a/f]; must match ELF, inferred only for exactly observed headers")
    return parser


def execute(args: argparse.Namespace) -> dict:
    # Resolve the parent, not the final component: mkdir must reject an existing
    # final symlink/directory/file rather than following it or merging outputs.
    output = args.output_dir.parent.resolve(strict=True) / args.output_dir.name
    with CheckedFile(args.input) as original:
        output.mkdir(mode=0o700, exist_ok=False)
        manifest = {"schema_version": 1, "status": "complete", "operation": args.command,
                    "input": {"path": str(args.input.absolute())}, "outputs": []}
        with tempfile.TemporaryDirectory(prefix=".work-", dir=output) as temporary:
            work = Path(temporary)
            snapshot = work / "input.bin"
            manifest["input"].update(original.copy(0, original.size, snapshot))
            original.check_unchanged()
            with CheckedFile(snapshot) as source:
                if args.command == "extract-fatbin":
                    extract_raw(source, output, manifest)
                elif args.command == "extract-cubin":
                    extract_cubins(source, output, work, manifest, args.cuobjdump, args.timeout)
                else:
                    create_fatbin(source, output, work, manifest, args.fatbinary, args.timeout, args.target)
        # Completion marker written last. Failure leaves a fresh directory, possibly
        # partial files, never a successful inventory; it is not reused on retry.
        with (output / "inventory.json").open("x", encoding="utf-8", newline="\n") as inventory:
            json.dump(manifest, inventory, indent=2, ensure_ascii=True)
            inventory.write("\n")
    return {"status": "complete", "output_dir": str(output), "inventory": str(output / "inventory.json"),
            "outputs": len(manifest["outputs"])}


def main(argv: list[str] | None = None) -> int:
    args = make_parser().parse_args(argv)
    try:
        summary = execute(args)
    except (FormatError, ToolError, OSError) as exc:
        print(json.dumps({"status": "error", "error": str(exc)}, ensure_ascii=True), file=sys.stderr)
        return 1
    print(json.dumps(summary, ensure_ascii=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
