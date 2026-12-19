//! math module and the shared argument binding rules.
mod stdlib_support;
use stdlib_support::*;

use carat_vm::stdlib;
use carat_vm::{LimitKind, Limits, Value};

#[test]
fn module_table() {
    assert_eq!(stdlib::MODULES, &["math", "json", "time", "path", "re", "csv"]);
    for m in stdlib::MODULES {
        assert!(stdlib::is_module(m));
    }
    assert!(!stdlib::is_module("os"));
    let expected: &[(&str, &[&str])] = &[
        ("math", &["sqrt", "floor", "ceil", "sin", "cos", "log", "exp", "fabs", "isnan", "isinf"]),
        ("json", &["loads", "dumps"]),
        ("time", &["time", "now_iso", "parse_iso", "format"]),
        ("path", &["join", "basename", "dirname", "stem", "extension", "normalize_relative"]),
        ("re", &["search", "match", "fullmatch", "findall", "sub", "split"]),
        ("csv", &["parse", "parse_dicts", "format", "format_dicts"]),
    ];
    for (module, functions) in expected {
        assert_eq!(stdlib::functions(module).unwrap(), *functions);
        for function in *functions {
            assert!(stdlib::has_function(module, function), "{module}.{function}");
        }
        assert!(!stdlib::has_function(module, "nope"));
    }
    assert!(stdlib::functions("os").is_none());
    assert!(!stdlib::has_function("os", "sqrt"));
    assert!(!stdlib::has_function("math", "pi"));
    assert!(!stdlib::has_function("time", "sleep"));
}

#[test]
fn constants() {
    assert!(matches!(stdlib::constant("math", "pi"), Some(Value::Float(x)) if x == std::f64::consts::PI));
    assert!(matches!(stdlib::constant("math", "e"), Some(Value::Float(x)) if x == std::f64::consts::E));
    assert!(matches!(stdlib::constant("math", "inf"), Some(Value::Float(x)) if x == f64::INFINITY));
    assert!(matches!(stdlib::constant("math", "nan"), Some(Value::Float(x)) if x.is_nan()));
    assert!(stdlib::constant("math", "tau").is_none());
    assert!(stdlib::constant("math", "sqrt").is_none());
    assert!(stdlib::constant("json", "pi").is_none());
    assert_eq!(stdlib::constants("math"), &["pi", "e", "inf", "nan"]);
    assert!(stdlib::constants("re").is_empty());
}

#[test]
fn unknown_function_is_attribute_error() {
    let mut env = Env::new();
    for module in stdlib::MODULES {
        raises(env.call(module, "no_such", vec![]), "AttributeError", "E_ATTRIBUTE");
    }
    raises(env.call("time", "sleep", vec![f(1.0)]), "AttributeError", "E_ATTRIBUTE");
    raises(env.call("re", "compile", vec![s("a")]), "AttributeError", "E_ATTRIBUTE");
    raises(env.call("csv", "reader", vec![s("a")]), "AttributeError", "E_ATTRIBUTE");
}

#[test]
fn binding_rules() {
    let mut env = Env::new();
    // positional or keyword
    assert_eq!(show(env.call("math", "sqrt", vec![i(4)])), "2.0");
    assert_eq!(show(env.call_kw("math", "sqrt", vec![], vec![("x", i(4))])), "2.0");
    // missing, too many, unknown keyword, duplicate
    let m = raises(env.call("math", "sqrt", vec![]), "TypeError", "E_ARG_BINDING");
    assert!(m.contains("missing required argument 'x'"), "{m}");
    let m = raises(env.call("math", "sqrt", vec![i(1), i(2)]), "TypeError", "E_ARG_BINDING");
    assert!(m.contains("takes 1 positional argument but 2 were given"), "{m}");
    let m = raises(env.call_kw("math", "sqrt", vec![], vec![("y", i(4))]), "TypeError", "E_ARG_BINDING");
    assert!(m.contains("unexpected keyword argument 'y'"), "{m}");
    let m = raises(env.call_kw("math", "sqrt", vec![i(4)], vec![("x", i(4))]), "TypeError", "E_ARG_BINDING");
    assert!(m.contains("multiple values for argument 'x'"), "{m}");
    raises(env.call_kw("math", "sqrt", vec![], vec![("x", i(4)), ("x", i(4))]), "TypeError", "E_ARG_BINDING");
    // optional parameter by position, by keyword, explicit None
    assert_eq!(show(env.call("math", "log", vec![i(8), i(2)])), "3.0");
    assert_eq!(show(env.call_kw("math", "log", vec![i(8)], vec![("base", i(2))])), "3.0");
    assert_eq!(show(env.call_kw("math", "log", vec![], vec![("base", i(2)), ("x", i(8))])), "3.0");
    assert_eq!(show(env.call("math", "log", vec![i(1), none()])), "0.0");
    let m = raises(env.call("math", "log", vec![i(8), i(2), i(3)]), "TypeError", "E_ARG_BINDING");
    assert!(m.contains("at most 2 positional arguments but 3 were given"), "{m}");
    raises(env.call("time", "time", vec![i(1)]), "TypeError", "E_ARG_BINDING");
    // keyword-only parameters cannot be positional
    raises(env.call("json", "dumps", vec![i(1), i(2)]), "TypeError", "E_ARG_BINDING");
    raises(env.call("csv", "parse", vec![s("a"), s(";")]), "TypeError", "E_ARG_BINDING");
    // variadic takes no keywords
    raises(env.call_kw("path", "join", vec![s("a")], vec![("parts", s("b"))]), "TypeError", "E_ARG_BINDING");
    // binding is checked before types
    raises(env.call("math", "sqrt", vec![s("a"), s("b")]), "TypeError", "E_ARG_BINDING");
}

#[test]
fn bool_is_not_a_number() {
    let mut env = Env::new();
    for func in ["sqrt", "floor", "ceil", "sin", "cos", "log", "exp", "fabs", "isnan", "isinf"] {
        let m = raises(env.call("math", func, vec![b(true)]), "TypeError", "E_TYPE");
        assert!(m.contains("not bool"), "{m}");
        raises(env.call("math", func, vec![s("1")]), "TypeError", "E_TYPE");
        raises(env.call("math", func, vec![none()]), "TypeError", "E_TYPE");
        raises(env.call("math", func, vec![list(vec![])]), "TypeError", "E_TYPE");
    }
    raises(env.call("math", "log", vec![i(2), b(true)]), "TypeError", "E_TYPE");
    raises(env.call("math", "log", vec![i(2), s("2")]), "TypeError", "E_TYPE");
}

#[test]
fn sqrt() {
    let mut env = Env::new();
    assert_eq!(show(env.call("math", "sqrt", vec![i(4)])), "2.0");
    assert_eq!(show(env.call("math", "sqrt", vec![f(2.0)])), "1.4142135623730951");
    assert_eq!(show(env.call("math", "sqrt", vec![i(0)])), "0.0");
    assert_eq!(show(env.call("math", "sqrt", vec![f(-0.0)])), "-0.0");
    assert_eq!(show(env.call("math", "sqrt", vec![f(f64::INFINITY)])), "inf");
    assert_eq!(show(env.call("math", "sqrt", vec![f(f64::NAN)])), "nan");
    raises(env.call("math", "sqrt", vec![i(-1)]), "ValueError", "E_VALUE");
    raises(env.call("math", "sqrt", vec![f(-0.5)]), "ValueError", "E_VALUE");
    raises(env.call("math", "sqrt", vec![f(f64::NEG_INFINITY)]), "ValueError", "E_VALUE");
}

#[test]
fn floor_and_ceil() {
    let mut env = Env::new();
    assert_eq!(show(env.call("math", "floor", vec![f(2.7)])), "2");
    assert_eq!(show(env.call("math", "floor", vec![f(-2.7)])), "-3");
    assert_eq!(show(env.call("math", "floor", vec![f(-0.0)])), "0");
    assert_eq!(show(env.call("math", "floor", vec![i(5)])), "5");
    assert_eq!(show(env.call("math", "floor", vec![i(i64::MIN)])), "-9223372036854775808");
    assert_eq!(show(env.call("math", "ceil", vec![f(2.1)])), "3");
    assert_eq!(show(env.call("math", "ceil", vec![f(-2.1)])), "-2");
    assert_eq!(show(env.call("math", "ceil", vec![f(-0.5)])), "0");
    assert_eq!(show(env.call("math", "ceil", vec![f(2.0)])), "2");
    assert_eq!(show(env.call("math", "ceil", vec![i(-7)])), "-7");
    assert_eq!(show(env.call("math", "floor", vec![f(1e15 + 0.5)])), "1000000000000000");
    // edges of the signed 64-bit range
    assert_eq!(show(env.call("math", "floor", vec![f(-9223372036854775808.0)])), "-9223372036854775808");
    assert_eq!(show(env.call("math", "ceil", vec![f(9223372036854774784.0)])), "9223372036854774784");
    for func in ["floor", "ceil"] {
        raises(env.call("math", func, vec![f(9223372036854775808.0)]), "OverflowError", "E_INT_OVERFLOW");
        raises(env.call("math", func, vec![f(-9223372036854777856.0)]), "OverflowError", "E_INT_OVERFLOW");
        raises(env.call("math", func, vec![f(1e300)]), "OverflowError", "E_INT_OVERFLOW");
        raises(env.call("math", func, vec![f(f64::INFINITY)]), "OverflowError", "E_INT_OVERFLOW");
        raises(env.call("math", func, vec![f(f64::NEG_INFINITY)]), "OverflowError", "E_INT_OVERFLOW");
        raises(env.call("math", func, vec![f(f64::NAN)]), "ValueError", "E_VALUE");
    }
}

#[test]
fn sin_and_cos() {
    let mut env = Env::new();
    assert_eq!(show(env.call("math", "sin", vec![i(0)])), "0.0");
    assert_eq!(show(env.call("math", "cos", vec![i(0)])), "1.0");
    assert_eq!(show(env.call("math", "sin", vec![f(std::f64::consts::FRAC_PI_2)])), "1.0");
    assert_eq!(show(env.call("math", "cos", vec![f(std::f64::consts::PI)])), "-1.0");
    assert_eq!(show(env.call("math", "sin", vec![f(std::f64::consts::PI)])), "1.2246467991473532e-16");
    assert_eq!(show(env.call("math", "cos", vec![f(std::f64::consts::FRAC_PI_2)])), "6.123233995736766e-17");
    assert_eq!(show(env.call("math", "sin", vec![f(f64::NAN)])), "nan");
    for func in ["sin", "cos"] {
        raises(env.call("math", func, vec![f(f64::INFINITY)]), "ValueError", "E_VALUE");
        raises(env.call("math", func, vec![f(f64::NEG_INFINITY)]), "ValueError", "E_VALUE");
    }
}

#[test]
fn log() {
    let mut env = Env::new();
    assert_eq!(show(env.call("math", "log", vec![i(1)])), "0.0");
    assert_eq!(show(env.call("math", "log", vec![f(std::f64::consts::E)])), "1.0");
    assert_eq!(show(env.call("math", "log", vec![i(10)])), "2.302585092994046");
    assert_eq!(show(env.call("math", "log", vec![i(8), i(2)])), "3.0");
    assert_eq!(show(env.call("math", "log", vec![i(100), i(10)])), "2.0");
    assert_eq!(show(env.call("math", "log", vec![f(0.25), f(0.5)])), "2.0");
    // Python: math.log(1000, 10) == 2.9999999999999996 (quotient of two natural logs)
    assert_eq!(show(env.call("math", "log", vec![i(1000), i(10)])), "2.9999999999999996");
    assert_eq!(show(env.call("math", "log", vec![f(f64::INFINITY)])), "inf");
    assert_eq!(show(env.call("math", "log", vec![f(f64::NAN)])), "nan");
    assert_eq!(show(env.call("math", "log", vec![i(2), f(f64::INFINITY)])), "0.0");
    raises(env.call("math", "log", vec![i(0)]), "ValueError", "E_VALUE");
    raises(env.call("math", "log", vec![f(-0.0)]), "ValueError", "E_VALUE");
    raises(env.call("math", "log", vec![i(-1)]), "ValueError", "E_VALUE");
    raises(env.call("math", "log", vec![f(f64::NEG_INFINITY)]), "ValueError", "E_VALUE");
    raises(env.call("math", "log", vec![i(2), i(0)]), "ValueError", "E_VALUE");
    raises(env.call("math", "log", vec![i(2), i(-2)]), "ValueError", "E_VALUE");
    raises(env.call("math", "log", vec![i(2), i(1)]), "ValueError", "E_VALUE");
    raises(env.call("math", "log", vec![i(2), f(1.0)]), "ValueError", "E_VALUE");
}

#[test]
fn exp_fabs_isnan_isinf() {
    let mut env = Env::new();
    assert_eq!(show(env.call("math", "exp", vec![i(0)])), "1.0");
    assert_eq!(show(env.call("math", "exp", vec![i(1)])), "2.718281828459045");
    assert_eq!(show(env.call("math", "exp", vec![i(-1000)])), "0.0");
    assert_eq!(show(env.call("math", "exp", vec![f(f64::INFINITY)])), "inf");
    assert_eq!(show(env.call("math", "exp", vec![f(f64::NEG_INFINITY)])), "0.0");
    assert_eq!(show(env.call("math", "exp", vec![f(f64::NAN)])), "nan");
    raises(env.call("math", "exp", vec![i(1000)]), "OverflowError", "E_FLOAT_OVERFLOW");
    raises(env.call("math", "exp", vec![f(709.9)]), "OverflowError", "E_FLOAT_OVERFLOW");

    assert_eq!(show(env.call("math", "fabs", vec![i(-3)])), "3.0");
    assert_eq!(show(env.call("math", "fabs", vec![f(-2.5)])), "2.5");
    assert_eq!(show(env.call("math", "fabs", vec![f(-0.0)])), "0.0");
    assert_eq!(show(env.call("math", "fabs", vec![f(f64::NEG_INFINITY)])), "inf");
    assert_eq!(show(env.call("math", "fabs", vec![i(i64::MIN)])), "9.223372036854776e+18");

    assert_eq!(show(env.call("math", "isnan", vec![f(f64::NAN)])), "True");
    assert_eq!(show(env.call("math", "isnan", vec![f(1.0)])), "False");
    assert_eq!(show(env.call("math", "isnan", vec![i(1)])), "False");
    assert_eq!(show(env.call("math", "isnan", vec![f(f64::INFINITY)])), "False");
    assert_eq!(show(env.call("math", "isinf", vec![f(f64::NEG_INFINITY)])), "True");
    assert_eq!(show(env.call("math", "isinf", vec![f(f64::INFINITY)])), "True");
    assert_eq!(show(env.call("math", "isinf", vec![f(f64::NAN)])), "False");
    assert_eq!(show(env.call("math", "isinf", vec![i(i64::MAX)])), "False");
}

#[test]
fn every_call_costs_fuel() {
    let mut env = Env::with_limits(Limits { fuel_instructions: 3, ..Limits::default() });
    for _ in 0..3 {
        ok(env.call("math", "fabs", vec![i(1)]));
    }
    limit(env.call("math", "fabs", vec![i(1)]), LimitKind::Fuel);
}
