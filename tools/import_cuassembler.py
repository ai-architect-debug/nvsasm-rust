#!/usr/bin/env python3
"""Development-only, non-executing importer for CuAssembler model expressions.

Uses Python's AST parser, NOT eval/exec or imports from the reference tree.
Run with python -I. Output contains feature evidence; it is not a SASS encoder.
"""
import argparse
import ast
import hashlib
import json
from pathlib import Path

MAX_BYTES = 16 * 1024 * 1024
ALLOWED_CALLS = {"CuInsAssemblerRepos", "CuInsAssembler", "CuSMVersion", "Matrix"}


def decode(node, depth=0):
    if depth > 64:
        raise ValueError("expression nesting exceeds limit")
    recurse = lambda child: decode(child, depth + 1)
    if isinstance(node, ast.Constant):
        if node.value is None or type(node.value) in (str, int):
            return node.value
    elif isinstance(node, (ast.List, ast.Tuple)):
        return [recurse(v) for v in node.elts]
    elif isinstance(node, ast.Dict):
        pairs = [(recurse(k), recurse(v)) for k, v in zip(node.keys, node.values)]
        if any(type(k) not in (str, int) for k, _ in pairs):
            raise ValueError("unsupported dictionary key")
        out = dict(pairs)
        if len(out) != len(pairs):
            raise ValueError("duplicate dictionary key")
        return out
    elif isinstance(node, ast.UnaryOp) and isinstance(node.op, (ast.USub, ast.UAdd)):
        value = recurse(node.operand)
        if type(value) is not int:
            raise ValueError("unary operator on non-integer")
        return -value if isinstance(node.op, ast.USub) else value
    elif isinstance(node, ast.Call) and isinstance(node.func, ast.Name):
        name = node.func.id
        if name not in ALLOWED_CALLS:
            raise ValueError("unsupported constructor")
        if node.keywords:
            if name != "CuInsAssemblerRepos" or len(node.keywords) != 1 or node.keywords[0].arg != "arch":
                raise ValueError("unsupported constructor keyword")
            if recurse(node.keywords[0].value) not in (80, 86):
                raise ValueError("repository target outside SM80/SM86 import scope")
        args = [recurse(arg) for arg in node.args]
        if name == "Matrix" and len(args) == 1 and isinstance(args[0], list):
            rows = args[0]
            if any(not isinstance(row, list) or any(type(v) is not int for v in row) for row in rows):
                raise ValueError("matrix must contain integer rows")
            if rows and any(len(row) != len(rows[0]) for row in rows):
                raise ValueError("ragged matrix")
            return rows
        if name == "CuSMVersion" and len(args) == 1 and type(args[0]) is int:
            return args[0]
        if name == "CuInsAssembler" and len(args) == 2 and args[0] == "" and isinstance(args[1], dict):
            return args[1]
        if name == "CuInsAssemblerRepos" and 1 <= len(args) <= 2 and isinstance(args[0], dict):
            if len(args) == 2 and args[1] not in (80, 86):
                raise ValueError("repository target outside SM80/SM86 import scope")
            return args[0]
    raise ValueError(f"unsupported syntax: {type(node).__name__}")


def integer(value):
    if type(value) is not int:
        raise ValueError("expected integer")
    return hex(value)


def convert(raw):
    if len(raw) > MAX_BYTES:
        raise ValueError("reference database exceeds size limit")
    tree = ast.parse(raw.decode("utf-8"), mode="eval")
    if not isinstance(tree.body, ast.Call) or not isinstance(tree.body.func, ast.Name) or tree.body.func.id != "CuInsAssemblerRepos":
        raise ValueError("expected repository root")
    repository = decode(tree.body)
    records = []
    for key, model in repository.items():
        if model["Arch"] not in (80, 86) or model["InsKey"] != key:
            raise ValueError("unsupported target or mismatched model key")
        modifier_map = model["InsModiSet"]
        if sorted(modifier_map.values()) != list(range(len(modifier_map))):
            raise ValueError("modifier indexes must be contiguous")
        modifiers = sorted(modifier_map, key=modifier_map.get)
        coefficients = model["PSol"]
        if any(len(row) != 1 for row in coefficients):
            raise ValueError("PSol must be a column vector")
        value_count = len(coefficients) - len(modifiers)
        if value_count < 0:
            raise ValueError("invalid feature dimensions")
        evidence = []
        samples = model["InsRecords"]
        if len(samples) != len(model["InsRepos"]):
            raise ValueError("instruction text and feature records are not paired")
        for (values, modi, code), sample in zip(model["InsRepos"], samples):
            if len(values) != value_count or any(m not in modifier_map for m in modi):
                raise ValueError("invalid evidence dimensions/modifiers")
            if len(sample) != 3 or type(sample[0]) is not int or type(sample[2]) is not str or sample[1] != code:
                raise ValueError("instruction text/code pairing mismatch")
            evidence.append({"values": [integer(v) for v in values], "modifiers": modi, "expected": integer(code),
                             "instruction": sample[2], "pc": integer(sample[0])})
        records.append({
            "model": {"key": key, "backend": f"sm{model['Arch']}", "modifiers": modifiers,
                      "value_count": value_count, "coefficients": [integer(row[0]) for row in coefficients],
                      "denominator": integer(model["PSolFac"]),
                      "constraints": [[integer(v) for v in row] for row in (model["ValNullMat"] or [])],
                      "conflict_count": len(model["ErrRecords"])},
            "evidence": evidence,
        })
    return {"schema_version": 1, "parser_abi": "cuassembler-feature-vector-v1",
            "source_sha256": hashlib.sha256(raw).hexdigest(), "models": records}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    with args.source.open("rb") as stream:
        raw = stream.read(MAX_BYTES + 1)
    result = convert(raw)
    payload = json.dumps(result, indent=2) + "\n"
    # No overwrite, no execution of code from the input directory.
    with args.output.open("x", encoding="utf-8", newline="\n") as stream:
        stream.write(payload)
    print(f"Imported {len(result['models'])} models; source SHA-256 {result['source_sha256']}")


if __name__ == "__main__":
    main()
