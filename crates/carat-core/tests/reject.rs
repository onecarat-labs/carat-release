//! Reject cases: each asserts the exact code and 1-based line/column, and
//! (unless noted) that it is the only diagnostic.

mod common;

use common::*;

const UNSUP: &str = "E_UNSUPPORTED_SYNTAX";
const LIT: &str = "E_UNSUPPORTED_LITERAL";
const SYN: &str = "E_SYNTAX";
const NS: &str = "E_RESERVED_NAMESPACE";
const FORBID: &str = "E_FORBIDDEN_NAME";
const FULL: &str = "E_FULLWIDTH_SYMBOL";

macro_rules! reject {
    ($($name:ident: $src:expr => $code:expr, $line:expr, $col:expr;)*) => {
        $(#[test] fn $name() { only($src, $code, $line, $col); })*
    };
}

// ----- §7 table, one test per row ---------------------------------------
reject! {
    t7_class: "class A:\n    x = 1\n\ny = 2\n" => UNSUP, 1, 1;
    t7_lambda: "f = lambda x: x + 1\n" => UNSUP, 1, 5;
    t7_with_open: "with open(\"a.txt\") as f:\n    data = f.read()\n" => UNSUP, 1, 1;
    t7_tuple_parens: "t = (a, b)\n" => UNSUP, 1, 5;
    t7_return_tuple: "def f(a, b):\n    return a, b\n" => UNSUP, 2, 12;
    t7_set_literal: "s = {a, b}\n" => UNSUP, 1, 5;
    t7_dict_comprehension: "d = {k: v for k in ks}\n" => UNSUP, 1, 11;
    t7_for_else: "for x in xs:\n    pass\nelse:\n    pass\n" => UNSUP, 3, 1;
    t7_while_else: "while x:\n    x -= 1\nelse:\n    pass\n" => UNSUP, 3, 1;
    t7_bare_except: "try:\n    pass\nexcept:\n    pass\n" => UNSUP, 3, 1;
    t7_is_non_none: "a = x is y\n" => UNSUP, 1, 7;
    t7_is_not_non_none: "a = x is not 0\n" => UNSUP, 1, 7;
    t7_star_args: "def f(*args):\n    pass\n" => UNSUP, 1, 7;
    t7_star_kwargs: "def f(a, **kwargs):\n    pass\n" => UNSUP, 1, 10;
    t7_nested_def: "def f():\n    def g():\n        pass\n    return 1\n" => UNSUP, 2, 5;
    t7_decorator: "@cache\ndef f():\n    pass\n" => UNSUP, 1, 1;
    t7_async_def: "async def f():\n    pass\n" => UNSUP, 1, 1;
    t7_await: "x = await f()\n" => UNSUP, 1, 5;
    t7_yield: "def f():\n    yield 1\n" => UNSUP, 2, 5;
    t7_walrus: "if (n := 10) > 5:\n    pass\n" => UNSUP, 1, 7;
    t7_del_name: "del x\n" => UNSUP, 1, 5;
    t7_backslash_continuation: "x = 1 + \\\n    2\n" => UNSUP, 1, 9;
    t7_octal: "x = 0o17\n" => LIT, 1, 5;
    t7_binary: "x = 0b101\n" => LIT, 1, 5;
    t7_complex: "x = 1j\n" => LIT, 1, 5;
    t7_bytes: "x = b\"abc\"\n" => LIT, 1, 5;
}

// ----- other unsupported Python constructs ------------------------------
reject! {
    nonlocal_stmt: "def f():\n    nonlocal x\n" => UNSUP, 2, 5;
    match_stmt: "match command:\n    case 1:\n        pass\n" => UNSUP, 1, 1;
    match_as_name: "match = 1\n" => UNSUP, 1, 1;
    case_as_name: "x = case\n" => UNSUP, 1, 5;
    class_nested_in_block: "if x:\n    class A:\n        pass\n" => UNSUP, 2, 5;
    with_plain: "with lock:\n    pass\n" => UNSUP, 1, 1;
    async_for: "async for x in y:\n    pass\n" => UNSUP, 1, 1;
    yield_expr: "def f():\n    x = yield\n" => UNSUP, 2, 9;
    lambda_argument: "sorted(xs, key=lambda x: x)\n" => UNSUP, 1, 16;
    decorator_with_call: "@app.route(\"/\")\ndef f():\n    pass\n" => UNSUP, 1, 1;
    empty_tuple: "t = ()\n" => UNSUP, 1, 5;
    tuple_single: "t = (a,)\n" => UNSUP, 1, 5;
    tuple_assign_rhs: "t = 1, 2\n" => UNSUP, 1, 5;
    tuple_rhs_trailing_comma: "t = 1,\n" => UNSUP, 1, 5;
    tuple_expression_statement: "a, b\n" => UNSUP, 1, 1;
    tuple_in_for_iter: "for x in a, b:\n    pass\n" => UNSUP, 1, 10;
    tuple_subscript: "x = m[1, 2]\n" => UNSUP, 1, 8;
    tuple_augassign: "x += 1, 2\n" => UNSUP, 1, 6;
    tuple_for_target_parens: "for (a, b) in xs:\n    pass\n" => UNSUP, 1, 5;
    generator_expression: "g = (x for x in xs)\n" => UNSUP, 1, 8;
    generator_argument: "s = sum(x for x in xs)\n" => UNSUP, 1, 11;
    set_single: "s = {a}\n" => UNSUP, 1, 5;
    set_comprehension: "s = {x for x in xs}\n" => UNSUP, 1, 8;
    star_list: "x = [*a, 1]\n" => UNSUP, 1, 6;
    star_call: "f(*a)\n" => UNSUP, 1, 3;
    double_star_call: "f(**d)\n" => UNSUP, 1, 3;
    double_star_dict: "x = {**d}\n" => UNSUP, 1, 6;
    star_target: "a, *b = c\n" => UNSUP, 1, 4;
    star_only_param: "def f(a, *, b=1):\n    pass\n" => UNSUP, 1, 10;
    slash_param: "def f(a, /):\n    pass\n" => UNSUP, 1, 10;
    semicolon: "a = 1; b = 2\n" => UNSUP, 1, 6;
    semicolon_trailing: "a = 1;\n" => UNSUP, 1, 6;
    one_line_if: "if x: pass\n" => UNSUP, 1, 7;
    one_line_def: "def f(): return 1\n" => UNSUP, 1, 10;
    one_line_else: "if x:\n    pass\nelse: pass\n" => UNSUP, 3, 7;
    one_line_while: "while x: x -= 1\n" => UNSUP, 1, 10;
    raise_from: "raise ValueError(\"x\") from e\n" => UNSUP, 1, 23;
    import_in_function: "def f():\n    import math\n" => UNSUP, 2, 5;
    from_import_in_block: "if x:\n    from m import y\n" => UNSUP, 2, 5;
    relative_import: "from . import x\n" => UNSUP, 1, 6;
    relative_import_module: "from .m import x\n" => UNSUP, 1, 6;
    relative_import_parent: "from ... import x\n" => UNSUP, 1, 6;
    dotted_import: "import a.b\n" => UNSUP, 1, 9;
    dotted_from_import: "from a.b import c\n" => UNSUP, 1, 7;
    star_import: "from m import *\n" => UNSUP, 1, 15;
    bit_and: "x = a & b\n" => UNSUP, 1, 7;
    bit_or: "x = a | b\n" => UNSUP, 1, 7;
    bit_xor: "x = a ^ b\n" => UNSUP, 1, 7;
    bit_not: "x = ~a\n" => UNSUP, 1, 5;
    shift_left: "x = a << 2\n" => UNSUP, 1, 7;
    shift_right: "x = a >> 2\n" => UNSUP, 1, 7;
    bit_and_assign: "x &= 1\n" => UNSUP, 1, 3;
    bit_or_assign: "x |= 1\n" => UNSUP, 1, 3;
    shift_assign: "x <<= 1\n" => UNSUP, 1, 3;
    matmul: "x = a @ b\n" => UNSUP, 1, 7;
    ellipsis: "x = ...\n" => UNSUP, 1, 5;
    diamond_not_equal: "x = a <> b\n" => UNSUP, 1, 7;
    attribute_assignment: "x.y = 1\n" => UNSUP, 1, 1;
    slice_assignment: "a[1:2] = b\n" => UNSUP, 1, 1;
    nested_target: "a, [b, c] = d\n" => UNSUP, 1, 4;
    single_unpack: "a, = x\n" => UNSUP, 1, 1;
    del_slice: "del a[1:2]\n" => UNSUP, 1, 5;
    del_attribute: "del a.b\n" => UNSUP, 1, 5;
    del_multiple: "del a[0], b[0]\n" => UNSUP, 1, 9;
    comprehension_second_for: "x = [a for a in b for c in d]\n" => UNSUP, 1, 19;
    comprehension_second_if: "x = [a for a in b if c if d]\n" => UNSUP, 1, 24;
    mutable_default: "def f(a=[]):\n    pass\n" => UNSUP, 1, 9;
    name_default: "def f(a=N):\n    pass\n" => UNSUP, 1, 9;
    fstring_default: "def f(a=f\"{x}\"):\n    pass\n" => UNSUP, 1, 9;
    type_optional: "x: Optional[int] = None\n" => UNSUP, 1, 4;
    type_any_param: "def f(a: Any):\n    pass\n" => UNSUP, 1, 10;
    type_tuple_return: "def f() -> tuple[int, int]:\n    pass\n" => UNSUP, 1, 12;
    type_string_forward_ref: "x: \"int\" = 1\n" => UNSUP, 1, 4;
    type_unknown_in_union: "x: int | Foo = 1\n" => UNSUP, 1, 10;
    type_dict_key_not_str: "x: dict[int, str] = y\n" => UNSUP, 1, 9;
    annotated_subscript: "a[0]: int = 1\n" => UNSUP, 1, 1;
    leading_zero_decimal: "x = 012\n" => LIT, 1, 5;
    unicode_prefix: "x = u\"abc\"\n" => LIT, 1, 5;
    raw_bytes_prefix: "x = rb'abc'\n" => LIT, 1, 5;
    complex_float: "x = 1.5e3J\n" => LIT, 1, 5;
    fstring_conversion: "x = f\"{y!r}\"\n" => LIT, 1, 9;
    fstring_conversion_with_spec: "x = f\"{y!s:>5}\"\n" => LIT, 1, 9;
    fstring_self_documenting: "x = f\"{y=}\"\n" => LIT, 1, 9;
    fstring_nested_spec: "x = f\"{y:{w}}\"\n" => LIT, 1, 10;
    fstring_bad_type: "x = f\"{y:q}\"\n" => LIT, 1, 10;
    fstring_bad_spec_grouping: "x = f\"{y:_}\"\n" => LIT, 1, 10;
    fstring_bad_spec_alt_form: "x = f\"{y:#x}\"\n" => LIT, 1, 10;
    fstring_nested: "x = f\"{f'{y}'}\"\n" => LIT, 1, 8;
}

// ----- reserved namespaces ----------------------------------------------
reject! {
    ns_as_value: "x = FILE\n" => NS, 1, 5;
    ns_assigned: "FILE = 1\n" => NS, 1, 1;
    ns_passed: "f(FILE)\n" => NS, 1, 3;
    ns_imported: "import FILE\n" => NS, 1, 8;
    ns_attribute_without_call: "x = FILE.READ\n" => NS, 1, 5;
    ns_import_alias: "import helper as AI\n" => NS, 1, 18;
    ns_from_import: "from UI import ASK\n" => NS, 1, 6;
    ns_from_import_name: "from helper import WINDOW\n" => NS, 1, 20;
    ns_def: "def UI():\n    pass\n" => NS, 1, 5;
    ns_param: "def f(AI):\n    pass\n" => NS, 1, 7;
    ns_for_target: "for DIR in xs:\n    pass\n" => NS, 1, 5;
    ns_subscript: "x = SKILL[0]\n" => NS, 1, 5;
    ns_call_directly: "RUNTIME()\n" => NS, 1, 1;
    ns_in_list: "x = [WINDOW]\n" => NS, 1, 6;
    ns_parenthesized: "(FILE).READ(p)\n" => NS, 1, 2;
    ns_augassign: "AI += 1\n" => NS, 1, 1;
    ns_except_as: "try:\n    pass\nexcept Exception as UI:\n    pass\n" => NS, 3, 21;
    ns_global: "def f():\n    global FILE\n" => NS, 2, 12;
    ns_in_fstring: "x = f\"{FILE}\"\n" => NS, 1, 8;
    ns_annotated: "DIR: int = 1\n" => NS, 1, 1;
}

// ----- forbidden names --------------------------------------------------
reject! {
    forbidden_call_eval: "eval(\"1 + 1\")\n" => FORBID, 1, 1;
    forbidden_call_exec_nested: "x = [exec(s)]\n" => FORBID, 1, 6;
    forbidden_call_input: "name = input(\"? \")\n" => FORBID, 1, 8;
    forbidden_def_open: "def open(path):\n    pass\n" => FORBID, 1, 5;
    forbidden_assign: "type = 1\n" => FORBID, 1, 1;
    forbidden_param: "def f(id):\n    pass\n" => FORBID, 1, 7;
    forbidden_for_target: "for next in xs:\n    pass\n" => FORBID, 1, 5;
    forbidden_import_alias: "import helper as set\n" => FORBID, 1, 18;
    forbidden_dunder_import: "m = __import__(\"os\")\n" => FORBID, 1, 5;
    forbidden_type_redefinition: "list = [1]\n" => FORBID, 1, 1;
    forbidden_type_def: "def str(x):\n    pass\n" => FORBID, 1, 5;
    forbidden_type_param: "def f(dict):\n    pass\n" => FORBID, 1, 7;
}

#[test]
fn forbidden_names_match_stdlib_json() {
    let text = include_str!("../../../api/stdlib.json");
    let json: serde_json::Value = serde_json::from_str(text).unwrap();
    let expected: Vec<&str> =
        json["not_available"]["builtins"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    assert_eq!(carat_core::ast::FORBIDDEN_NAMES, expected.as_slice());
    for name in expected {
        has(&format!("{name}()\n"), FORBID, 1, 1);
        has(&format!("def {name}():\n    pass\n"), FORBID, 1, 5);
    }
}

#[test]
fn emitted_codes_exist_in_errors_json() {
    let text = include_str!("../../../api/errors.json");
    let json: serde_json::Value = serde_json::from_str(text).unwrap();
    let known = json["static_codes"].as_object().unwrap();
    for code in SYNTAX_CODES {
        assert!(known.contains_key(*code), "{code} missing from api/errors.json");
    }
}

#[test]
fn forbidden_names_as_methods_keys_and_reads_are_not_flagged() {
    ok("x = d.open()\ny = {\"type\": 1}\nz = s.format(id=1)\n");
}

#[test]
fn forbidden_call_has_replacement_hint() {
    let out = parse("f = open(\"a.txt\")\n");
    assert_eq!(out.diagnostics.len(), 1);
    assert!(out.diagnostics[0].hint_en.as_deref().unwrap().contains("FILE.READ"));
}

#[test]
fn unsupported_syntax_carries_example_from_the_table() {
    let out = parse("def f(a, b):\n    return a, b\n");
    assert_eq!(out.diagnostics[0].example.as_deref(), Some("return [a, b]"));
    let out = parse("t = (a, b)\n");
    assert_eq!(out.diagnostics[0].example.as_deref(), Some("[a, b]"));
    let out = parse("try:\n    pass\nexcept:\n    pass\n");
    assert_eq!(out.diagnostics[0].example.as_deref(), Some("except Exception:"));
    let out = parse("a = x is y\n");
    assert_eq!(out.diagnostics[0].example.as_deref(), Some("x == y"));
    let out = parse("with open(\"a\") as f:\n    pass\n");
    assert!(out.diagnostics[0].hint_ja.as_deref().unwrap().contains("FILE.READ"));
    let out = parse("x = await f()\n");
    assert!(out.diagnostics[0].hint_en.as_deref().unwrap().contains("AI.PARALLEL"));
}

// ----- NFKC collisions and constant overflow ----------------------------
reject! {
    nfkc_collision_fullwidth: "x = 1\nｘ = 2\n" => "E_IDENT_NFKC_COLLISION", 2, 1;
    nfkc_collision_reported_once_per_spelling: "x = 1\nｘ = 2\nｘ = 3\nx = 4\n" => "E_IDENT_NFKC_COLLISION", 2, 1;
    nfkc_collision_halfwidth_kana: "カナ = 1\ny = ｶﾅ\n" => "E_IDENT_NFKC_COLLISION", 2, 5;
    nfkc_collision_in_fstring: "x = 1\ny = f\"{ｘ}\"\n" => "E_IDENT_NFKC_COLLISION", 2, 8;
    overflow_i64_max_plus_one: "x = 9223372036854775808\n" => "E_CONST_OVERFLOW", 1, 5;
    overflow_huge: "x = 99999999999999999999999999\n" => "E_CONST_OVERFLOW", 1, 5;
    overflow_hex: "x = 0xFFFFFFFFFFFFFFFF\n" => "E_CONST_OVERFLOW", 1, 5;
    overflow_hex_huge: "x = 0x1_0000_0000_0000_0000\n" => "E_CONST_OVERFLOW", 1, 5;
    overflow_min_literal_as_power_base: "x = -9223372036854775808 ** 2\n" => "E_CONST_OVERFLOW", 1, 6;
    overflow_min_minus_one: "x = -9223372036854775809\n" => "E_CONST_OVERFLOW", 1, 6;
    overflow_parenthesized_magnitude: "x = -(9223372036854775808)\n" => "E_CONST_OVERFLOW", 1, 7;
}

// ----- full-width symbols -----------------------------------------------
reject! {
    fullwidth_open_paren: "print（1)\n" => FULL, 1, 6;
    fullwidth_close_paren: "print(1）\n" => FULL, 1, 8;
    fullwidth_colon: "if x：\n    pass\n" => FULL, 1, 5;
    fullwidth_comma: "f(a，b)\n" => FULL, 1, 4;
    fullwidth_equals: "x ＝ 1\n" => FULL, 1, 3;
    fullwidth_plus: "x = 1 ＋ 2\n" => FULL, 1, 7;
    fullwidth_double_quotes: "print(“hello world”)\n" => FULL, 1, 7;
    fullwidth_single_quotes: "x = ‘a’\n" => FULL, 1, 5;
    fullwidth_quotation_mark: "x = ＂a＂\n" => FULL, 1, 5;
    fullwidth_space_between_tokens: "x = 1\u{3000}+ 2\n" => FULL, 1, 6;
    fullwidth_digits: "x = １２\n" => FULL, 1, 5;
    ideographic_comma: "f(a、b)\n" => FULL, 1, 4;
}

#[test]
fn fullwidth_symbols_inside_strings_and_comments_are_fine() {
    ok("x = \"（全角）：＝“”\"  # コメント（全角）：\n");
}

#[test]
fn fullwidth_hint_names_the_ascii_symbol() {
    let out = parse("print（1)\n");
    assert!(out.diagnostics[0].hint_en.as_deref().unwrap().contains("`(`"));
}

// ----- plain syntax errors ----------------------------------------------
reject! {
    syn_missing_value: "x = \n" => SYN, 1, 5;
    syn_missing_operand: "x = 1 +\n" => SYN, 1, 8;
    syn_unterminated_string: "x = \"abc\ny = 1\n" => SYN, 1, 5;
    syn_unterminated_triple: "x = \"\"\"abc\n" => SYN, 1, 5;
    syn_backslash_newline_in_short_string: "x = \"a\\\nb\"\n" => SYN, 1, 7;
    syn_unknown_escape: "x = \"\\q\"\n" => SYN, 1, 6;
    syn_octal_escape: "x = \"\\012\"\n" => SYN, 1, 6;
    syn_named_escape: "x = \"\\N{DASH}\"\n" => SYN, 1, 6;
    syn_short_hex_escape: "x = \"\\x4\"\n" => SYN, 1, 6;
    syn_surrogate_escape: "x = \"\\ud800\"\n" => SYN, 1, 6;
    syn_out_of_range_escape: "x = \"\\U00110000\"\n" => SYN, 1, 6;
    syn_bad_string_prefix: "x = ff\"a\"\n" => SYN, 1, 5;
    syn_lone_cr: "x = 1\ry = 2\n" => SYN, 1, 6;
    syn_nul: "x = 1\0\n" => SYN, 1, 6;
    syn_control_char: "x = 1\u{1}\n" => SYN, 1, 6;
    syn_form_feed: "x = 1\u{c}\n" => SYN, 1, 6;
    syn_nbsp: "x =\u{a0}1\n" => SYN, 1, 4;
    syn_bom_in_middle: "x = \u{FEFF}1\n" => SYN, 1, 5;
    syn_double_underscore_number: "x = 1__0\n" => SYN, 1, 5;
    syn_trailing_underscore_number: "x = 1_\n" => SYN, 1, 5;
    syn_empty_hex: "x = 0x\n" => SYN, 1, 5;
    syn_number_then_letters: "x = 1abc\n" => SYN, 1, 5;
    syn_dollar: "x = $\n" => SYN, 1, 5;
    syn_question_mark: "x = a ? b\n" => SYN, 1, 7;
    syn_bang: "x = !a\n" => SYN, 1, 5;
    syn_stray_backslash: "x = \\ 1\n" => SYN, 1, 5;
    syn_default_order: "def f(a=1, b):\n    pass\n" => SYN, 1, 12;
    syn_duplicate_param: "def f(a, a):\n    pass\n" => SYN, 1, 10;
    syn_duplicate_function: "def f():\n    pass\ndef f():\n    pass\n" => SYN, 3, 5;
    syn_return_outside_function: "return 1\n" => SYN, 1, 1;
    syn_break_outside_loop: "break\n" => SYN, 1, 1;
    syn_continue_in_function_outside_loop: "for x in xs:\n    pass\ndef f():\n    continue\n" => SYN, 4, 5;
    syn_global_at_module_level: "global x\n" => SYN, 1, 1;
    syn_try_without_handler: "try:\n    pass\nx = 1\n" => SYN, 1, 1;
    syn_try_else_without_except: "try:\n    pass\nelse:\n    pass\nfinally:\n    pass\n" => SYN, 3, 1;
    syn_stray_else: "else:\n    pass\n" => SYN, 1, 1;
    syn_stray_except: "except ValueError:\n    pass\n" => SYN, 1, 1;
    syn_except_dotted: "try:\n    pass\nexcept a.b:\n    pass\n" => SYN, 3, 9;
    syn_except_expression: "try:\n    pass\nexcept f():\n    pass\n" => SYN, 3, 9;
    syn_positional_after_keyword: "f(a=1, 2)\n" => SYN, 1, 8;
    syn_unclosed_paren: "x = (1 + 2\n" => SYN, 1, 5;
    syn_unclosed_bracket_reports_innermost: "x = [(1, {2\n" => SYN, 1, 10;
    syn_extra_close_paren: "x = 1)\n" => SYN, 1, 6;
    syn_mismatched_brackets: "x = [1)\n" => SYN, 1, 7;
    syn_assign_to_literal: "1 = x\n" => SYN, 1, 1;
    syn_assign_to_call: "f() = 1\n" => SYN, 1, 1;
    syn_assign_to_keyword: "True = 1\n" => SYN, 1, 1;
    syn_assign_to_parenthesized: "(a) = 1\n" => SYN, 1, 1;
    syn_assign_to_expression: "a + b = 1\n" => SYN, 1, 1;
    syn_augassign_multiple_targets: "a, b += 1\n" => SYN, 1, 6;
    syn_two_names: "print x\n" => SYN, 1, 7;
    syn_missing_colon: "if x\n    pass\n" => SYN, 1, 5;
    syn_def_without_parens: "def f:\n    pass\n" => SYN, 1, 6;
    syn_keyword_as_name: "def = 1\n" => SYN, 1, 5;
    syn_keyword_normalized_from_fullwidth: "ｉｆ = 1\n" => SYN, 1, 1;
    syn_missing_in: "for x of xs:\n    pass\n" => SYN, 1, 7;
    syn_dict_missing_value: "x = {\"a\": }\n" => SYN, 1, 11;
    syn_empty_subscript: "x = a[]\n" => SYN, 1, 7;
    syn_attribute_keyword: "x = a.if\n" => SYN, 1, 7;
    syn_fstring_empty_field: "x = f\"{}\"\n" => SYN, 1, 7;
    syn_fstring_unclosed_field: "x = f\"{y\"\n" => SYN, 1, 7;
    syn_fstring_lone_close_brace: "x = f\"a}b\"\n" => SYN, 1, 8;
    syn_fstring_backslash_in_expr: "x = f\"{y + '\\n'}\"\n" => SYN, 1, 13;
    syn_fstring_hash_in_expr: "x = f\"{y # c}\"\n" => SYN, 1, 10;
    syn_fstring_newline_in_expr: "x = f\"\"\"{y +\n1}\"\"\"\n" => SYN, 1, 13;
    syn_fstring_same_quote_in_triple: "x = f\"\"\"{d[\"k\"]}\"\"\"\n" => SYN, 1, 12;
    syn_fstring_bad_expression: "x = f\"{1 +}\"\n" => SYN, 1, 11;
    syn_fstring_two_expressions: "x = f\"{a b}\"\n" => SYN, 1, 10;
    syn_fstring_tuple: "x = f\"{a, b}\"\n" => SYN, 1, 9;
}

// ----- indentation ------------------------------------------------------
reject! {
    indent_tab: "if x:\n\ty = 1\n" => "E_INDENT_TAB", 2, 1;
    indent_tab_after_spaces: "if x:\n  \ty = 1\n" => "E_INDENT_TAB", 2, 3;
    indent_fullwidth_space: "if x:\n\u{3000}y = 1\n" => "E_INDENT_FULLWIDTH", 2, 1;
    indent_other_whitespace: "if x:\n\u{a0}y = 1\n" => "E_INDENT", 2, 1;
    indent_inconsistent_dedent: "if x:\n        y = 1\n    z = 2\n" => "E_INDENT", 3, 1;
    indent_unexpected: "x = 1\n    y = 2\n" => "E_INDENT", 2, 1;
    indent_unexpected_first_line: "  x = 1\n" => "E_INDENT", 1, 1;
    indent_missing_block: "if x:\ny = 1\n" => "E_INDENT", 2, 1;
    indent_missing_block_at_eof: "def f():\n" => "E_INDENT", 2, 1;
    indent_deeper_inside_block: "if x:\n    y = 1\n      z = 2\n" => "E_INDENT", 3, 1;
}

#[test]
fn tabs_are_fine_outside_indentation() {
    ok("x\t=\t1\t# tab\nif x:\n    y = [\n\t1,\n\t2]\n");
}

#[test]
fn every_tab_indented_line_is_reported() {
    assert_eq!(
        diags("if x:\n\ty = 1\n\tz = 2\nw = 3\n"),
        [("E_INDENT_TAB".to_string(), 2, 1), ("E_INDENT_TAB".to_string(), 3, 1)]
    );
}

// ----- several diagnostics in one run -----------------------------------

#[test]
fn independent_errors_are_all_reported_in_source_order() {
    let src = "x = 0o7 + 0b1\nclass A:\n    pass\ny = (1, 2)\ndef f():\n    z = FILE\n    return a, b\nw = \"\\q\" + eval(s)\n";
    assert_eq!(
        diags(src),
        [
            (LIT.to_string(), 1, 5),
            (LIT.to_string(), 1, 11),
            (UNSUP.to_string(), 2, 1),
            (UNSUP.to_string(), 4, 5),
            (NS.to_string(), 6, 9),
            (UNSUP.to_string(), 7, 12),
            (SYN.to_string(), 8, 6),
            (FORBID.to_string(), 8, 12),
        ]
    );
}

#[test]
fn errors_inside_nested_blocks_do_not_hide_later_statements() {
    let src = "def f(x):\n    if x:\n        y = x +\n        z = lambda: 1\n    else:\n        del x\n    return x\nt = {1, 2}\n";
    assert_eq!(
        diags(src),
        [(SYN.to_string(), 3, 16), (UNSUP.to_string(), 4, 13), (UNSUP.to_string(), 6, 13), (UNSUP.to_string(), 8, 5)]
    );
}

#[test]
fn nested_def_body_is_still_checked() {
    assert_eq!(
        diags("def f():\n    def g():\n        return 1, 2\n"),
        [(UNSUP.to_string(), 2, 5), (UNSUP.to_string(), 3, 16)]
    );
}

#[test]
fn diagnostic_span_end_is_exclusive() {
    let out = parse("x = lambda: 1\n");
    let s = out.diagnostics[0].span;
    assert_eq!(span_of(s), (1, 5, 1, 11));
    let out = parse("あ = 0o17\n");
    assert_eq!(span_of(out.diagnostics[0].span), (1, 5, 1, 9));
}

#[test]
fn file_label_is_normalized() {
    let out = carat_core::parse_source("dir\\a.carat", b"x = (1, 2)\n");
    assert_eq!(out.diagnostics[0].file, "dir/a.carat");
    assert!(!out.ok());
}
