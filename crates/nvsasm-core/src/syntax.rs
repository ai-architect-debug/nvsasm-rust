//! Bounded SM80/SM86 SASS parsing and CuAssembler-compatible feature lowering.
//! Hex encoding comments are discarded, never used to recover operands or bits.
use crate::{model::parse_integer, target::Backend};
use num_bigint::BigInt;
use num_traits::ToPrimitive;
use thiserror::Error;

const MAX_INSTRUCTION: usize = 16 * 1024;
const MAX_OPERANDS: usize = 32;
const ADDRESS_OPS: &[&str] = &[
    "BRA", "BRX", "BRXU", "CALL", "JMP", "JMX", "JMXU", "RET", "BSSY",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OperandKind {
    Indexed,
    Integer,
    FloatBits,
    Address,
    Constant,
    UniformConstant,
    Descriptor,
    Scoreboards,
    Literal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Operand {
    pub kind: OperandKind,
    pub spelling: String,
    pub form: String,
    pub values: Vec<BigInt>,
    pub modifiers: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct ParsedInstruction {
    pub backend: Backend,
    pub opcode: String,
    pub key: String,
    pub values: Vec<BigInt>,
    pub modifiers: Vec<String>,
    pub pc: u64,
    pub operands: Vec<Operand>,
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
#[error("SASS parse error: {0}")]
pub struct ParseError(pub String);
fn err(text: impl Into<String>) -> ParseError {
    ParseError(text.into())
}

pub fn parse_instruction(
    text: &str,
    backend: Backend,
    pc: u64,
) -> Result<ParsedInstruction, ParseError> {
    if !matches!(backend, Backend::Sm80 | Backend::Sm86) {
        return Err(err(format!(
            "{backend} parser/feature ABI is not validated"
        )));
    }
    if text.len() > MAX_INSTRUCTION || !text.is_ascii() {
        return Err(err("input must be ASCII and at most 16 KiB"));
    }
    if pc % 16 != 0 {
        return Err(err("instruction PC must be 16-byte aligned"));
    }
    let clean = strip_comments(text)?;
    let mut s = clean.trim();
    if let Some(head) = s.strip_suffix(';') {
        s = head.trim();
    }
    if s.is_empty() || s.contains(';') || s.contains(['&', '?', '`']) {
        return Err(err("expected one instruction; directives, labels and scheduling annotations are unsupported"));
    }
    let mut predicate = 7u32;
    let mut guard_class = None;
    if s.starts_with('@') {
        let at = s
            .find(char::is_whitespace)
            .ok_or_else(|| err("predicate without instruction"))?;
        let pred = &s[1..at];
        let (negative, pred) = pred.strip_prefix('!').map_or((false, pred), |v| (true, v));
        let (tag, value) = indexed(pred)?.ok_or_else(|| err("invalid guard predicate"))?;
        if tag != "P" && tag != "UP" {
            return Err(err("guard must be P or UP"));
        }
        guard_class = Some(tag);
        predicate = value + if negative { 8 } else { 0 };
        s = s[at..].trim_start();
    }
    let at = s.find(char::is_whitespace).unwrap_or(s.len());
    let full_opcode = &s[..at];
    let op_tokens: Vec<_> = full_opcode.split('.').collect();
    if op_tokens
        .iter()
        .any(|t| t.is_empty() || !t.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'))
        || !op_tokens[0].as_bytes()[0].is_ascii_uppercase()
    {
        return Err(err("invalid opcode or modifier"));
    }
    let opcode = op_tokens[0];
    if let Some(class) = guard_class {
        if (class == "UP") != opcode.starts_with('U') {
            return Err(err("guard predicate class disagrees with opcode datapath"));
        }
    }
    if opcode == "UNDEF" {
        return Err(err("raw UNDEF instructions are forbidden"));
    }
    let operand_text = branch_separator(s[at..].trim(), opcode);
    let tokens = split_operands(&operand_text)?;
    let mut result = ParsedInstruction {
        backend,
        opcode: opcode.into(),
        key: opcode.into(),
        values: vec![predicate.into()],
        modifiers: op_tokens.iter().map(|t| format!("0_{t}")).collect(),
        pc,
        operands: Vec::new(),
    };
    for (i, token) in tokens.iter().enumerate() {
        // Spaces around punctuation are insignificant, but never merge two words
        // such as `R 1` or `R1 R2` into a different valid operand.
        let b = token.as_bytes();
        for (start, _) in token.match_indices(char::is_whitespace) {
            let end = start
                + b[start..]
                    .iter()
                    .take_while(|c| c.is_ascii_whitespace())
                    .count();
            if start > 0
                && end < b.len()
                && (b[start - 1].is_ascii_alphanumeric() || b[start - 1] == b'_')
                && (b[end].is_ascii_alphanumeric() || b[end] == b'_')
            {
                return Err(err("whitespace between operand words"));
            }
        }
        let compact: String = token.chars().filter(|c| !c.is_ascii_whitespace()).collect();
        let operand = parse_operand(&compact, opcode, full_opcode)?;
        result.key.push('_');
        result.key.push_str(&operand.form);
        result.values.extend(operand.values.iter().cloned());
        result
            .modifiers
            .extend(operand.modifiers.iter().map(|m| format!("{}_{m}", i + 1)));
        result.operands.push(operand);
    }
    if matches!(opcode, "PLOP3" | "UPLOP3") {
        if result.values.len() < 3 {
            return Err(err("PLOP3 is missing LUT operands"));
        }
        let i = result.values.len() - 2;
        let lut = result.values[i]
            .to_u32()
            .filter(|v| *v <= 255)
            .ok_or_else(|| err("PLOP3 LUT must be 8 bits"))?;
        result.values[i] = ((lut & 7) + ((lut & 0xf8) << 5)).into();
    } else if [
        "I2F", "I2I", "F2I", "F2F", "I2FP", "I2IP", "F2IP", "F2FP", "FRND",
    ]
    .contains(&opcode)
    {
        if full_opcode.contains("64") {
            result.modifiers.push("0_CVT64".into());
        }
    } else if ADDRESS_OPS.contains(&opcode)
        && result.key.ends_with("_II")
        && !op_tokens.contains(&"ABS")
    {
        let i = result.values.len() - 1;
        result.values[i] -= BigInt::from(pc) + 16;
        if result.values[i] < BigInt::from(0) {
            result.modifiers.push("0_NegAddrOffset".into());
        }
    }
    if [
        "I2I",
        "F2F",
        "IDP",
        "TLD4",
        "VADD",
        "VMAD",
        "VSHL",
        "VSHR",
        "VSET",
        "VSETP",
        "VMNMX",
        "VABSDIFF",
        "VABSDIFF4",
        "HMMA",
        "IMMA",
        "I2IP",
        "F2FP",
    ]
    .contains(&opcode)
    {
        let types = [
            "S4", "S8", "S16", "S32", "S64", "U4", "U8", "U16", "U32", "U64", "F16", "F32", "F64",
        ];
        let mut pos = 0;
        for modifier in &mut result.modifiers {
            if let Some(m) = modifier.strip_prefix("0_") {
                if (opcode == "TLD4" && ["R", "G", "B", "A"].contains(&m))
                    || (opcode != "TLD4" && types.contains(&m))
                {
                    modifier.push_str(&format!("@{pos}"));
                    pos += 1;
                }
            }
        }
    }
    Ok(result)
}

fn strip_comments(text: &str) -> Result<String, ParseError> {
    let b = text.as_bytes();
    let mut out = String::new();
    let mut i = 0;
    while i < b.len() {
        if b[i..].starts_with(b"/*") {
            let end = text[i + 2..]
                .find("*/")
                .ok_or_else(|| err("unterminated block comment"))?;
            i += end + 4;
            out.push(' ');
        } else if b[i..].starts_with(b"//") {
            i = text[i..].find('\n').map_or(b.len(), |n| i + n);
            out.push(' ');
        } else {
            out.push(char::from(b[i]));
            i += 1;
        }
    }
    Ok(out)
}

fn branch_separator(text: &str, opcode: &str) -> String {
    let prefix = if text.starts_with("UR") {
        2
    } else if text.starts_with('R') {
        1
    } else {
        0
    };
    if ADDRESS_OPS.contains(&opcode) && !text.contains(',') && prefix != 0 {
        let end = prefix
            + text[prefix..]
                .bytes()
                .take_while(u8::is_ascii_digit)
                .count();
        let rest = text[end..].trim();
        if end > prefix && (rest.starts_with("0x") || rest.starts_with("-0x")) {
            return format!("{},{}", &text[..end], rest);
        }
    }
    text.into()
}

fn split_operands(s: &str) -> Result<Vec<&str>, ParseError> {
    if s.is_empty() {
        return Ok(Vec::new());
    }
    let mut stack = Vec::new();
    let mut start = 0;
    let mut out = Vec::new();
    for (i, b) in s.bytes().enumerate() {
        match b {
            b'[' | b'{' => {
                stack.push(b);
                if stack.len() > 4 {
                    return Err(err("excessive operand nesting"));
                }
            }
            b']' | b'}' => {
                if stack.pop() != Some(if b == b']' { b'[' } else { b'{' }) {
                    return Err(err("mismatched operand delimiters"));
                }
            }
            b',' if stack.is_empty() => {
                out.push(s[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    if !stack.is_empty() {
        return Err(err("unclosed operand delimiter"));
    }
    out.push(s[start..].trim());
    if out.len() > MAX_OPERANDS || out.iter().any(|t| t.is_empty()) {
        return Err(err("empty or excessive operands"));
    }
    Ok(out)
}

fn indexed(s: &str) -> Result<Option<(&'static str, u32)>, ParseError> {
    let special = match s {
        "RZ" => Some(("R", 255)),
        "URZ" => Some(("UR", 63)),
        "PT" => Some(("P", 7)),
        "UPT" => Some(("UP", 7)),
        _ => None,
    };
    if special.is_some() {
        return Ok(special);
    }
    for (tag, max) in [
        ("SBSET", 63),
        ("UR", 63),
        ("UP", 7),
        ("SB", 5),
        ("SR", 255),
        ("R", 255),
        ("P", 7),
        ("B", 31),
    ] {
        if let Some(digits) = s.strip_prefix(tag) {
            if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                let n = digits
                    .parse::<u32>()
                    .ok()
                    .filter(|n| *n <= max)
                    .ok_or_else(|| err(format!("{tag} index out of range")))?;
                return Ok(Some((tag, n)));
            }
        }
    }
    Ok(None)
}

fn modifiers(s: &str) -> Result<(String, Vec<String>), ParseError> {
    let mut s = s;
    let mut mods = Vec::new();
    let mut absolute = false;
    while let Some(c) = s.chars().next() {
        let name = match c {
            '-' => "cNEG",
            '~' => "cINV",
            '!' => "cNOT",
            '|' => {
                if absolute {
                    return Err(err("nested absolute modifier"));
                }
                absolute = true;
                "cABS"
            }
            _ => break,
        };
        mods.push(name.to_string());
        s = &s[1..];
    }
    if absolute {
        let pos = s
            .find('|')
            .ok_or_else(|| err("unclosed absolute modifier"))?;
        let combined = format!("{}{}", &s[..pos], &s[pos + 1..]);
        if combined.contains('|') {
            return Err(err("unexpected absolute modifier"));
        }
        let (main, suffix) = split_suffix(&combined, false)?;
        mods.extend(suffix);
        return Ok((main, mods));
    }
    if s.contains('|') {
        return Err(err("unexpected absolute modifier"));
    }
    let (main, suffix) = split_suffix(s, false)?;
    mods.extend(suffix);
    Ok((main, mods))
}

fn split_suffix(s: &str, immediate: bool) -> Result<(String, Vec<String>), ParseError> {
    let mut depth = 0;
    let mut suffix = None;
    for (i, b) in s.bytes().enumerate() {
        match b {
            b'[' => depth += 1,
            b']' => depth -= 1,
            b'.' if depth == 0 => {
                let next = s.as_bytes().get(i + 1).copied().unwrap_or(0);
                if !immediate || next.is_ascii_alphabetic() {
                    suffix = Some(i);
                    break;
                }
            }
            _ => {}
        }
    }
    let (main, tail) = suffix.map_or((s, ""), |i| (&s[..i], &s[i + 1..]));
    let mods: Vec<_> = if tail.is_empty() {
        Vec::new()
    } else {
        tail.split('.').map(str::to_owned).collect()
    };
    if main.is_empty()
        || suffix.is_some() && tail.is_empty()
        || mods
            .iter()
            .any(|m| m.is_empty() || !m.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
    {
        return Err(err("malformed operand modifier"));
    }
    Ok((main.to_owned(), mods))
}

fn operand(
    kind: OperandKind,
    spelling: &str,
    form: &str,
    values: Vec<BigInt>,
    mods: Vec<String>,
) -> Operand {
    Operand {
        kind,
        spelling: spelling.into(),
        form: form.into(),
        values,
        modifiers: mods,
    }
}

fn parse_operand(s: &str, opcode: &str, full_opcode: &str) -> Result<Operand, ParseError> {
    if s.is_empty() {
        return Err(err("empty operand"));
    }
    if let Some(set) = s.strip_prefix('{').and_then(|v| v.strip_suffix('}')) {
        if opcode != "DEPBAR" {
            return Err(err("scoreboard sets are supported only for DEPBAR"));
        }
        let mut mask = 0u32;
        for bit in set.split(',') {
            let n = bit
                .parse::<u32>()
                .ok()
                .filter(|v| *v < 6)
                .ok_or_else(|| err("invalid scoreboard set"))?;
            if mask & (1 << n) != 0 {
                return Err(err("duplicate scoreboard"));
            }
            mask |= 1 << n;
        }
        return Ok(operand(
            OperandKind::Scoreboards,
            s,
            "SBSET",
            vec![mask.into()],
            vec![],
        ));
    }
    if s.starts_with("0x") || s.starts_with("-0x") {
        let (value, mut mods) = split_suffix(s, true)?;
        let v = parse_integer(&value).map_err(|e| err(e.to_string()))?;
        if value.starts_with('-') {
            mods.insert(0, "NegIntImme".into());
        }
        return Ok(operand(OperandKind::Integer, s, "II", vec![v], mods));
    }
    if s.as_bytes()[0].is_ascii_digit()
        || s.starts_with(['-', '+'])
        || ["INF", "NAN", "QNAN"].iter().any(|p| s.starts_with(p))
    {
        // Do not feed a register/constant absolute-value suffix through the float lexer.
        if !s.contains(['|', '[']) {
            let (fi, fmods) = split_suffix(s, true)?;
            let fi_normal = fi.replace("QNAN", "NAN");
            if fi.starts_with("0f") || fi.starts_with("0F") || fi_normal.parse::<f64>().is_ok() {
                let bits = float_bits(&fi_normal, opcode, full_opcode)?;
                return Ok(operand(
                    OperandKind::FloatBits,
                    s,
                    "FI",
                    vec![bits.into()],
                    fmods,
                ));
            }
        }
    }
    let (main, mut mods) = modifiers(s)?;
    if let Some((tag, value)) = indexed(&main)? {
        return Ok(operand(
            OperandKind::Indexed,
            s,
            tag,
            vec![value.into()],
            mods,
        ));
    }
    if main.starts_with('[') {
        if !mods.is_empty() {
            return Err(err("outer address modifiers unsupported"));
        }
        let (form, vals, amods) = address(&main)?;
        return Ok(operand(OperandKind::Address, s, &form, vals, amods));
    }
    if main.starts_with("c[") || main.starts_with("cx[") || main.starts_with("desc[") {
        let (prefix, kind) = if main.starts_with("c[") {
            ("c", OperandKind::Constant)
        } else if main.starts_with("cx[") {
            ("cx", OperandKind::UniformConstant)
        } else {
            ("desc", OperandKind::Descriptor)
        };
        let rest = &main[prefix.len()..];
        let end = rest
            .find(']')
            .ok_or_else(|| err("unclosed bank/descriptor"))?;
        let bank = &rest[1..end];
        let addr = &rest[end + 1..];
        if !addr.starts_with('[') {
            return Err(err("constant/descriptor address missing"));
        }
        let bank = if prefix == "c" {
            if !bank.starts_with("0x") {
                return Err(err("constant bank must be hex"));
            }
            parse_integer(bank).map_err(|e| err(e.to_string()))?
        } else {
            let (tag, n) = indexed(bank)?.ok_or_else(|| err("bank/descriptor must be UR"))?;
            if tag != "UR" {
                return Err(err("bank/descriptor must be UR"));
            }
            n.into()
        };
        let (form, vals, mut amods) = address(addr)?;
        let mut values = vec![bank];
        values.extend(vals);
        amods.append(&mut mods);
        return Ok(operand(
            kind,
            s,
            &format!("{}{}", if prefix == "desc" { "d" } else { prefix }, form),
            values,
            amods,
        ));
    }
    // Named hardware literals are model modifiers. No symbols/expressions are evaluated.
    if s.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.'))
        && s.bytes().any(|b| b.is_ascii_alphabetic())
    {
        return Ok(operand(
            OperandKind::Literal,
            s,
            "L",
            vec![],
            vec![s.into()],
        ));
    }
    Err(err(format!("unsupported operand {s:?}")))
}

fn address(s: &str) -> Result<(String, Vec<BigInt>, Vec<String>), ParseError> {
    let inner = s
        .strip_prefix('[')
        .and_then(|v| v.strip_suffix(']'))
        .ok_or_else(|| err("invalid address brackets"))?;
    if inner.is_empty() || inner.contains(['[', ']']) {
        return Err(err("empty or nested address"));
    }
    let mut normalized = String::new();
    for (i, c) in inner.char_indices() {
        if c == '-' && i > 0 && inner.as_bytes()[i - 1] != b'+' {
            normalized.push('+');
        }
        normalized.push(c);
    }
    let mut r = None;
    let mut ur = None;
    let mut imm = None;
    for term in normalized.split('+') {
        if term.is_empty() {
            return Err(err("empty address term"));
        }
        if term.starts_with("0x") || term.starts_with("-0x") {
            if imm.is_some() {
                return Err(err("multiple address immediates"));
            }
            imm = Some(parse_integer(term).map_err(|e| err(e.to_string()))?);
        } else {
            let (main, mods) = modifiers(term)?;
            let (tag, n) = indexed(&main)?.ok_or_else(|| err("invalid address register"))?;
            let slot = match tag {
                "R" => &mut r,
                "UR" => &mut ur,
                _ => return Err(err("address register must be R or UR")),
            };
            if slot.is_some() {
                return Err(err("duplicate address register type"));
            }
            if mods.iter().any(|m| m.starts_with('c')) {
                return Err(err("prefix modifiers on address registers unsupported"));
            }
            *slot = Some((
                n,
                mods.into_iter()
                    .map(|m| format!("{tag}.{m}"))
                    .collect::<Vec<_>>(),
            ));
        }
    }
    let mut form = String::from("A");
    let mut vals = Vec::new();
    let mut mods = Vec::new();
    for (tag, item) in [("R", r), ("UR", ur)] {
        if let Some((n, m)) = item {
            form.push_str(tag);
            vals.push(n.into());
            mods.extend(m);
        }
    }
    let i = imm.unwrap_or_else(|| 0.into());
    if i < BigInt::from(0) {
        mods.push("NegIntImme".into());
    }
    form.push('I');
    vals.push(i);
    Ok((form, vals, mods))
}

fn float_bits(s: &str, opcode: &str, full: &str) -> Result<u64, ParseError> {
    let prec = match opcode.as_bytes()[0] {
        b'H' => 16,
        b'F' => 32,
        b'D' => 64,
        _ if ["MUFU", "RRO"].contains(&opcode) => {
            if full.contains("64") {
                64
            } else if full.contains("16") {
                16
            } else {
                32
            }
        }
        _ => {
            return Err(err(
                "decimal immediates require a known floating opcode; use hex for integers",
            ))
        }
    };
    if let Some(hex) = s.strip_prefix("0f").or_else(|| s.strip_prefix("0F")) {
        let bits = u64::from_str_radix(hex, 16).map_err(|_| err("invalid raw float bits"))?;
        if bits > if prec == 16 { 0xffff } else { 0xffff_ffff } {
            return Err(err("raw float payload exceeds encoded width"));
        }
        return Ok(bits);
    }
    let value = s
        .parse::<f64>()
        .map_err(|_| err("invalid floating immediate"))?;
    if value.is_nan() {
        return Err(err("NaN payload is ambiguous; use explicit 0f bits"));
    }
    match prec {
        64 => Ok(value.to_bits() >> 32),
        32 => {
            let v = value as f32;
            if value.is_finite() && !v.is_finite() {
                return Err(err("FP32 immediate overflow"));
            }
            Ok(u64::from(v.to_bits()))
        }
        _ => half_bits(value).map(u64::from),
    }
}

fn half_bits(value: f64) -> Result<u16, ParseError> {
    let bits = value.to_bits();
    let sign = ((bits >> 48) & 0x8000) as u16;
    if value.is_infinite() {
        return Ok(sign | 0x7c00);
    }
    if value == 0.0 {
        return Ok(sign);
    }
    let exponent = ((bits >> 52) & 0x7ff) as i32 - 1023;
    let mantissa = (bits & 0x000f_ffff_ffff_ffff) | (1u64 << 52);
    let rounded = |shift: u32| -> u64 {
        if shift >= 64 {
            return 0;
        }
        let q = mantissa >> shift;
        let rem = mantissa & ((1u64 << shift) - 1);
        let half = 1u64 << (shift - 1);
        q + u64::from(rem > half || rem == half && q & 1 == 1)
    };
    if exponent < -14 {
        return Ok(sign | rounded((28 - exponent) as u32) as u16);
    }
    if exponent > 15 {
        return Err(err("FP16 immediate overflow"));
    }
    let significand = rounded(42);
    let result = (((exponent + 15) as u64) << 10) + (significand - 1024);
    if result >= 0x7c00 {
        return Err(err("FP16 immediate overflow"));
    }
    Ok(sign | result as u16)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn parse(s: &str) -> ParsedInstruction {
        parse_instruction(s, Backend::Sm80, 0).unwrap()
    }
    #[test]
    fn predication_reuse_constants_and_negative_immediates() {
        let p = parse("@!P0 IMAD.WIDE.U32 R2, R3.reuse, -0x10, c[0x0][0x28];");
        assert_eq!(p.key, "IMAD_R_R_II_cAI");
        assert_eq!(
            p.values,
            vec![
                8.into(),
                2.into(),
                3.into(),
                (-16).into(),
                0.into(),
                40.into()
            ]
        );
        assert_eq!(
            p.modifiers,
            vec!["0_IMAD", "0_WIDE", "0_U32", "2_reuse", "3_NegIntImme"]
        );
    }
    #[test]
    fn address_canonicalization_and_specials() {
        let p = parse("LDG.E RZ, desc[UR4][UR5+R2.64-0x10];");
        assert_eq!(p.key, "LDG_R_dARURI");
        assert_eq!(
            p.values,
            vec![
                7.into(),
                255.into(),
                4.into(),
                2.into(),
                5.into(),
                (-16).into()
            ]
        );
        assert_eq!(p.modifiers, vec!["0_LDG", "0_E", "2_R.64", "2_NegIntImme"]);
        assert_eq!(
            parse("DEPBAR.LE SB0, 0x1, {4,2};").values,
            vec![7.into(), 0.into(), 1.into(), 20.into()]
        );
        assert_eq!(
            parse("S2R R0, SR_TID.X;").modifiers,
            vec!["0_S2R", "2_SR_TID.X"]
        );
    }
    #[test]
    fn floats_and_position_dependent_modifiers() {
        assert_eq!(
            parse("FFMA R0, R1, R2, -0;").values.last(),
            Some(&BigInt::from(0x8000_0000u32))
        );
        assert_eq!(
            parse("HADD2 R0, R1, 1, -0;").values[3],
            BigInt::from(0x3c00)
        );
        assert_eq!(parse("DADD R0, R1, 1;").values[3], BigInt::from(0x3ff00000));
        assert_eq!(
            parse("F2F.F32.F64 R0, R2;").modifiers,
            vec!["0_F2F", "0_F32@0", "0_F64@1", "0_CVT64"]
        );
        assert_eq!(
            parse("FADD R0, R1, 0f7fc01234;").values[3],
            BigInt::from(0x7fc01234u32)
        );
    }
    #[test]
    fn branches_use_pc_and_ignore_opcode_comments() {
        let p =
            parse_instruction("/*0040*/ BRA 0x20; /* 0xdeadbeef */", Backend::Sm86, 0x40).unwrap();
        assert_eq!(p.values, vec![7.into(), (-48).into()]);
        assert!(p.modifiers.contains(&"0_NegAddrOffset".into()));
        assert_eq!(parse("RET.REL.NODEC R10 0x0;").key, "RET_R_II");
        assert_eq!(
            parse("MOV R0,R1; /* anything */").values,
            parse("MOV R0,R1;").values
        );
    }
    #[test]
    fn malformed_and_unsupported_fail_not_panic() {
        for s in [
            "",
            "☃",
            "MOV R256,R1;",
            "MOV R0,,R1;",
            "MOV R0,R1; EXIT;",
            "MOV R0,[R1+R2];",
            "MOV R0, [R1;",
            "NOP &wr=0;",
            "UNDEF 0x1,0x2;",
            "MOV R0,|R1;",
            "BRA `(.L0);",
            "NOP /*",
            "FADD R0,R1,+QNAN;",
            "IMAD R0,R1,1,R2;",
            "MOV R 1,R2;",
            "@UP0 MOV R0,R1;",
            "@P0 UMOV UR0,UR1;",
            "MOV R0,0x1/* comment must not join digits */2;",
        ] {
            assert!(parse_instruction(s, Backend::Sm80, 0).is_err(), "{s}");
        }
        assert!(parse_instruction("NOP;", Backend::Sm120, 0).is_err());
        assert!(parse_instruction("NOP;", Backend::Sm80, 1).is_err());
    }
    #[test]
    fn corpus_edge_syntax_regressions() {
        assert_eq!(
            parse("ATOM.E.ADD.F16x2.RN.STRONG.GPU P0,RZ,desc[UR8][R2.64],R5;").key,
            "ATOM_P_R_dARI_R"
        );
        let p = parse("HMUL2 R4,R0.H0_H0,|c[0x0] [0x168].H1_H1|;");
        assert!(p.modifiers.contains(&"3_cABS".into()));
        assert!(p.modifiers.contains(&"3_H1_H1".into()));
        let p = parse("BRXU UR18 -0x7360;");
        assert_eq!(p.key, "BRXU_UR_II");
        assert_eq!(p.values, vec![7.into(), 18.into(), (-0x7370).into()]);
    }

    #[test]
    fn every_prefix_and_ascii_mutation_is_panic_free() {
        for original in [
            "@!P0 IADD3 R1,R2,-0x1,RZ;",
            "LDG.E R2,desc[UR4][R6.64+-0x10];",
            "HFMA2 R0,|R1.H0_H0|,0f3c00,1;",
        ] {
            for end in 0..=original.len() {
                assert!(std::panic::catch_unwind(|| parse_instruction(
                    &original[..end],
                    Backend::Sm80,
                    0
                ))
                .is_ok());
            }
            for index in 0..original.len() {
                for replacement in [b' ', b',', b'[', b']', b'|', b'@', b'/', b';', 0x7f] {
                    let mut b = original.as_bytes().to_vec();
                    b[index] = replacement;
                    let s = String::from_utf8(b).unwrap();
                    assert!(
                        std::panic::catch_unwind(|| parse_instruction(&s, Backend::Sm80, 0))
                            .is_ok(),
                        "{s}"
                    );
                }
            }
        }
    }

    #[test]
    fn half_rounds_ties_even_and_preserves_subnormals() {
        assert_eq!(half_bits(1.0 + 2f64.powi(-11)).unwrap(), 0x3c00);
        assert_eq!(half_bits(1.0 + 3.0 * 2f64.powi(-11)).unwrap(), 0x3c02);
        assert_eq!(half_bits(2f64.powi(-24)).unwrap(), 1);
        assert_eq!(half_bits(2f64.powi(-25)).unwrap(), 0);
        assert_eq!(half_bits(-0.0).unwrap(), 0x8000);
        assert!(half_bits(65536.0).is_err());
    }
}
