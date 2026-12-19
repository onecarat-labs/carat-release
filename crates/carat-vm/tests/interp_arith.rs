//! Numbers, bool, comparison, boolean operators (GRAMMAR_EBNF §3.3).
mod common;
use carat_vm::ExcKind;
use common::*;

#[test]
fn integer_and_float_arithmetic() {
    check_exprs(&[
        ("1 + 2", "3"),
        ("7 - 10", "-3"),
        ("6 * 7", "42"),
        ("7 / 2", "3.5"),
        ("4 / 2", "2.0"),
        ("1 / 3", "0.3333333333333333"),
        ("0.1 + 0.2", "0.30000000000000004"),
        ("1 + 2.5", "3.5"),
        ("3 * 1.5", "4.5"),
        ("1_000 + 0x10", "1016"),
        ("-(-3)", "3"),
        ("+3", "3"),
        ("-2.5", "-2.5"),
        ("1e300 * 1e300", "inf"),
        ("9223372036854775807", "9223372036854775807"),
        ("-9223372036854775808", "-9223372036854775808"),
        ("9223372036854775806 + 1", "9223372036854775807"),
        ("-9223372036854775807 - 1", "-9223372036854775808"),
    ]);
}

#[test]
fn floor_division_and_modulo_round_toward_negative_infinity() {
    check_exprs(&[
        ("7 // 2", "3"),
        ("-7 // 2", "-4"),
        ("7 // -2", "-4"),
        ("-7 // -2", "3"),
        ("-7 % 2", "1"),
        ("7 % -2", "-1"),
        ("-7 % -2", "-1"),
        ("7 % 2", "1"),
        ("6 % 3", "0"),
        ("-6 % 3", "0"),
        ("7.0 // 2", "3.0"),
        ("-7.0 // 2", "-4.0"),
        ("7 // 2.0", "3.0"),
        ("7.0 // -2", "-4.0"),
        ("-7.5 % 2", "0.5"),
        ("7.5 % -2", "-0.5"),
        ("5.0 % 3", "2.0"),
        ("10 % 3.5", "3.0"),
        ("-1.0 // 3", "-1.0"),
        ("1.0 % -3", "-2.0"),
        ("6.0 % 3", "0.0"),
        ("6.0 % -3", "-0.0"),
        ("(-9223372036854775807 - 1) % -1", "0"),
        ("(-9223372036854775807 - 1) // 1", "-9223372036854775808"),
    ]);
}

#[test]
fn power() {
    check_exprs(&[
        ("2 ** 10", "1024"),
        ("2 ** -1", "0.5"),
        ("2 ** -2", "0.25"),
        ("(-2) ** -1", "-0.5"),
        ("2 ** 0.5", "1.4142135623730951"),
        ("4 ** 0.5", "2.0"),
        ("(-2) ** 3", "-8"),
        ("-2 ** 2", "-4"),
        ("2 ** 3 ** 2", "512"),
        ("2 ** 62", "4611686018427387904"),
        ("(-2) ** 63", "-9223372036854775808"),
        ("0 ** 0", "1"),
        ("0.0 ** 0", "1.0"),
        ("10 ** 18", "1000000000000000000"),
        ("1 ** 9223372036854775807", "1"),
        ("(-1) ** 9223372036854775807", "-1"),
        ("0 ** 9223372036854775807", "0"),
        ("10 ** -400", "0.0"),
        ("(-8.0) ** 2", "64.0"),
        ("(-8.0) ** 3", "-512.0"),
        ("2.0 ** 3", "8.0"),
        ("-1 ** 0.5", "-1.0"),
    ]);
    exprs_raise(&["0 ** -1", "0.0 ** -1", "0 ** -0.5"], ExcKind::ZeroDivisionError, "E_ZERO_DIVISION");
    exprs_raise(&["(-8) ** (1 / 3)", "(-2.5) ** 0.5"], ExcKind::ValueError, "E_VALUE");
    exprs_raise(&["2 ** 63", "3 ** 100", "2 ** 9223372036854775807", "2.0 ** 1024", "10.0 ** 400"], ExcKind::OverflowError, "E_INT_OVERFLOW");
}

#[test]
fn division_by_zero() {
    exprs_raise(
        &["1 / 0", "1 // 0", "1 % 0", "1.0 / 0", "1.0 // 0", "1.0 % 0.0", "1 / 0.0", "0 / 0", "0.0 // 0.0"],
        ExcKind::ZeroDivisionError,
        "E_ZERO_DIVISION",
    );
}

#[test]
fn int_overflow_is_an_exception_not_a_wraparound() {
    exprs_raise(
        &[
            "9223372036854775807 + 1",
            "-9223372036854775807 - 2",
            "9223372036854775807 * 2",
            "(-9223372036854775807 - 1) // -1",
            "-(-9223372036854775807 - 1)",
            "abs(-9223372036854775807 - 1)",
            "4611686018427387904 * 2",
            "(-9223372036854775807 - 1) * -1",
        ],
        ExcKind::OverflowError,
        "E_INT_OVERFLOW",
    );
    check("try:\n    x = 2 ** 63\nexcept OverflowError as e:\n    print(e.code)\n", "E_INT_OVERFLOW");
}

#[test]
fn bool_is_not_a_number() {
    exprs_raise(
        &[
            "True + 1",
            "1 + True",
            "True + True",
            "-True",
            "+True",
            "True < 2",
            "True < False",
            "True * 3",
            "'a' * True",
            "[1] * True",
            "True / 2",
            "2 ** True",
            "abs(True)",
            "sum([True])",
            "round(True)",
            "range(True)",
        ],
        ExcKind::TypeError,
        "E_TYPE",
    );
    check_exprs(&[
        ("True == 1", "False"),
        ("1 == True", "False"),
        ("False == 0", "False"),
        ("True == True", "True"),
        ("True != 1", "True"),
        ("int(True)", "1"),
        ("int(False)", "0"),
        ("float(True)", "1.0"),
        ("1 in [True]", "False"),
        ("True in [1, True]", "True"),
        ("not True", "False"),
        ("isinstance(True, int)", "False"),
    ]);
    raises("x = [1, 2]\ny = x[True]\n", ExcKind::TypeError, "E_TYPE");
}

#[test]
fn equality_never_raises_across_types() {
    check_exprs(&[
        ("1 == 1.0", "True"),
        ("1 != 1.0", "False"),
        ("None == None", "True"),
        ("None == 0", "False"),
        ("None == False", "False"),
        ("'a' == 1", "False"),
        ("'1' == 1", "False"),
        ("[] == {}", "False"),
        ("[] == ''", "False"),
        ("[1, 2] == [1, 2.0]", "True"),
        ("[1, 2] == [1, 2, 3]", "False"),
        ("[1, [2, 'x']] == [1, [2, 'x']]", "True"),
        ("{'a': 1} == {'a': 1.0}", "True"),
        ("{'a': 1, 'b': 2} == {'b': 2, 'a': 1}", "True"),
        ("{'a': 1} == {'a': 2}", "False"),
        ("{'a': 1} == {'b': 1}", "False"),
        ("{'a': 1} != {'a': 1, 'b': 2}", "True"),
        ("'日本' == '日本'", "True"),
        ("9007199254740993 == 9007199254740992.0", "False"),
        ("9007199254740992 == 9007199254740992.0", "True"),
        ("9223372036854775807 == 9223372036854775808.0", "False"),
        ("9223372036854775807 < 9223372036854775808.0", "True"),
        ("float('nan') == float('nan')", "False"),
        ("float('nan') != float('nan')", "True"),
        ("0.0 == -0.0", "True"),
        ("1 == 1.5", "False"),
    ]);
}

#[test]
fn ordering() {
    check_exprs(&[
        ("1 < 2", "True"),
        ("2 <= 2", "True"),
        ("3 > 2.5", "True"),
        ("1 < 2.5", "True"),
        ("2.5 >= 3", "False"),
        ("'a' < 'b'", "True"),
        ("'abc' < 'abd'", "True"),
        ("'ab' < 'abc'", "True"),
        ("'Z' < 'a'", "True"),
        ("'あ' < 'ア'", "True"),
        ("'z' < 'あ'", "True"),
        ("'\u{10000}' > '\u{ffff}'", "True"),
        ("[1, 2] < [1, 3]", "True"),
        ("[1, 2] < [1, 2, 0]", "True"),
        ("[] < [0]", "True"),
        ("[1, 'a'] < [2, 5]", "True"),
        ("[1, 2] <= [1, 2]", "True"),
        ("[1, 2] > [1, 2]", "False"),
        ("[[1], [2]] < [[1], [3]]", "True"),
        ("float('nan') < 1", "False"),
        ("float('nan') >= 1", "False"),
        ("1 < float('inf')", "True"),
        ("[float('nan')] < [float('nan')]", "False"),
    ]);
    exprs_raise(
        &[
            "1 < 'a'",
            "'a' >= 1",
            "None < None",
            "None < 1",
            "{'a': 1} < {'a': 2}",
            "[1] < [None]",
            "[1] < 2",
            "[1, 'a'] < [1, 5]",
            "'a' < ['a']",
        ],
        ExcKind::TypeError,
        "E_TYPE",
    );
}

#[test]
fn chained_comparison_evaluates_the_middle_once_and_short_circuits() {
    check(
        r#"
def mid():
    print("mid")
    return 2
def never():
    print("never")
    return 0
print(1 < mid() < 3)
print(3 < mid() < never())
print(1 < 2 > 5)
print(3 > 2 >= 2 == 2.0 != 1)
print(1 < 2 < 3 < 4)
print(1 == 1 in [1])
"#,
        "mid\nTrue\nmid\nFalse\nFalse\nTrue\nTrue\nTrue",
    );
}

#[test]
fn boolean_operators_return_operands() {
    check_exprs(&[
        ("1 and 2", "2"),
        ("0 and 2", "0"),
        ("'' and 2", ""),
        ("0 or 'x'", "x"),
        ("'' or []", "[]"),
        ("None or 0", "0"),
        ("3 or 4", "3"),
        ("[] or {} or 0.0", "0.0"),
        ("1 and 2 and 3", "3"),
        ("not 0", "True"),
        ("not 'a'", "False"),
        ("not []", "True"),
        ("not None", "True"),
        ("not 0.0", "True"),
        ("not [0]", "False"),
        ("1 if 0 else 2", "2"),
        ("1 if 'x' else 2", "1"),
        ("None is None", "True"),
        ("0 is None", "False"),
        ("0 is not None", "True"),
        ("None is not None", "False"),
        ("not 1 == 2", "True"),
        ("1 or 1 / 0", "1"),
        ("0 and 1 / 0", "0"),
    ]);
    check(
        r#"
def t(x):
    print("eval", x)
    return x
r = t(0) or t(5) or t(7)
print(r)
r = t(1) and t(0) and t(9)
print(r)
print(t(1) if t(0) else t(2))
"#,
        "eval 0\neval 5\n5\neval 1\neval 0\n0\neval 0\neval 2\n2",
    );
}

#[test]
fn membership() {
    check_exprs(&[
        ("1 in [1.0]", "True"),
        ("'ab' in 'cabd'", "True"),
        ("'' in 'x'", "True"),
        ("'本' in '日本語'", "True"),
        ("'x' in ''", "False"),
        ("'k' in {'k': 1}", "True"),
        ("'z' in {'k': 1}", "False"),
        ("1 in {'k': 1}", "False"),
        ("None in {'k': 1}", "False"),
        ("[1] in {'k': 1}", "False"),
        ("3 not in [1, 2]", "True"),
        ("[1] in [[1], [2]]", "True"),
        ("None in [0, None]", "True"),
        ("'a' in ['b']", "False"),
        ("'a' not in 'abc'", "False"),
    ]);
    exprs_raise(&["1 in 'abc'", "1 in 5", "'a' in None", "None in 'abc'"], ExcKind::TypeError, "E_TYPE");
}

#[test]
fn operand_type_errors() {
    exprs_raise(
        &[
            "1 + '1'",
            "'1' + 1",
            "'a' * 'b'",
            "'a' - 'b'",
            "[1] + 1",
            "[1] - [1]",
            "None + 1",
            "'a' * 1.5",
            "{'a': 1} + {'b': 2}",
            "-'a'",
            "-[1]",
            "+None",
            "'a' / 2",
            "'a' % 2",
            "[1] ** 2",
        ],
        ExcKind::TypeError,
        "E_TYPE",
    );
}

#[test]
fn evaluation_order_is_left_to_right() {
    check(
        r#"
def t(x):
    print(x)
    return x
r = t(1) + t(2) * t(3)
print(r)
a = [t(10), t(20)]
d = {"k" + str(t(1)): t(2)}
print(max(t(5), t(4)))
"#,
        "1\n2\n3\n7\n10\n20\n1\n2\n5\n4\n5",
    );
}
