//! Static type sets. A value's static type is the set of basic kinds it may
//! have; [`ALL`] means "unknown". A check only fires when a set is provably
//! disjoint from what is accepted, so unknown never produces an error.

use carat_core::ast::{BinOp, TypeAtomKind, TypeExpr};

pub const INT: u8 = 1;
pub const FLOAT: u8 = 2;
pub const STR: u8 = 4;
pub const BOOL: u8 = 8;
pub const NONE: u8 = 16;
pub const LIST: u8 = 32;
pub const DICT: u8 = 64;
pub const NUM: u8 = INT | FLOAT;
pub const ALL: u8 = 127;

const KINDS: [(u8, &str); 7] =
    [(INT, "int"), (FLOAT, "float"), (STR, "str"), (BOOL, "bool"), (NONE, "None"), (LIST, "list"), (DICT, "dict")];

/// Kinds accepted where `ty` is annotated (`float` also accepts int, §4).
pub fn accept_of(ty: &TypeExpr) -> u8 {
    let mut m = 0;
    for a in &ty.alternatives {
        m |= match &a.kind {
            TypeAtomKind::Int => INT,
            TypeAtomKind::Float => FLOAT | INT,
            TypeAtomKind::Str => STR,
            TypeAtomKind::Bool => BOOL,
            TypeAtomKind::None => NONE,
            TypeAtomKind::List(_) => LIST,
            TypeAtomKind::Dict(_) => DICT,
        };
    }
    if m == 0 { ALL } else { m }
}

/// Source text of an annotation, for messages.
pub fn type_text(ty: &TypeExpr) -> String {
    let mut parts = Vec::new();
    for a in &ty.alternatives {
        parts.push(match &a.kind {
            TypeAtomKind::Int => "int".to_string(),
            TypeAtomKind::Float => "float".to_string(),
            TypeAtomKind::Str => "str".to_string(),
            TypeAtomKind::Bool => "bool".to_string(),
            TypeAtomKind::None => "None".to_string(),
            TypeAtomKind::List(None) => "list".to_string(),
            TypeAtomKind::Dict(None) => "dict".to_string(),
            TypeAtomKind::List(Some(t)) => format!("list[{}]", type_text(t)),
            TypeAtomKind::Dict(Some(t)) => format!("dict[str, {}]", type_text(t)),
        });
    }
    parts.join(" | ")
}

/// Parses a type string of `api/stdlib.json` (`"str | None"`, `"list[str]"`,
/// `"number"`, `"any"`). Anything not understood is [`ALL`].
pub fn parse_contract_type(s: &str) -> u8 {
    let mut m = 0;
    let mut depth = 0usize;
    let mut start = 0usize;
    let mut pieces = Vec::new();
    for (i, c) in s.char_indices() {
        match c {
            '[' => depth += 1,
            ']' => depth = depth.saturating_sub(1),
            '|' if depth == 0 => {
                pieces.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    pieces.push(&s[start..]);
    for p in pieces {
        let head = p.split('[').next().unwrap_or("").trim();
        m |= match head {
            "int" => INT,
            "float" => FLOAT,
            "number" => NUM,
            "str" => STR,
            "bool" => BOOL,
            "None" => NONE,
            "list" => LIST,
            "dict" => DICT,
            _ => return ALL,
        };
    }
    if m == 0 { ALL } else { m }
}

/// `int | str` style text of a kind set.
pub fn mask_name(m: u8) -> String {
    if m & ALL == ALL {
        return "any".to_string();
    }
    let names: Vec<&str> = KINDS.iter().filter(|(k, _)| m & k != 0).map(|(_, n)| *n).collect();
    names.join(" | ")
}

fn bin_pair(op: BinOp, a: u8, b: u8) -> u8 {
    let num = |k: u8| k == INT || k == FLOAT;
    if num(a) && num(b) {
        return match op {
            BinOp::Div => FLOAT,
            // A negative int exponent gives a float.
            BinOp::Pow if a == INT && b == INT => INT | FLOAT,
            _ if a == INT && b == INT => INT,
            _ => FLOAT,
        };
    }
    match op {
        BinOp::Add if a == b && (a == STR || a == LIST) => a,
        BinOp::Mul if (a == STR || a == LIST) && b == INT => a,
        BinOp::Mul if a == INT && (b == STR || b == LIST) => b,
        // `"%d" % x` is not specified either way; never reported.
        BinOp::Mod if a == STR => STR,
        _ => 0,
    }
}

/// Result kinds of `l op r`; 0 when no combination of operand kinds is valid.
pub fn binary(op: BinOp, l: u8, r: u8) -> u8 {
    let mut out = 0;
    for (a, _) in KINDS {
        if l & a == 0 {
            continue;
        }
        for (b, _) in KINDS {
            if r & b != 0 {
                out |= bin_pair(op, a, b);
            }
        }
    }
    out
}

/// True when some kinds of `l` and `r` can be ordered with `<` (§3.3).
pub fn orderable(l: u8, r: u8) -> bool {
    (l & NUM != 0 && r & NUM != 0) || (l & STR != 0 && r & STR != 0) || (l & LIST != 0 && r & LIST != 0)
}
