//! re module: Python-style functions on the linear-time regex engine.
mod stdlib_support;
use stdlib_support::*;

use carat_vm::{LimitKind, Limits, Value, VmResult};

fn re2(env: &mut Env, function: &str, pattern: &str, subject: &str) -> VmResult<Value> {
    env.call("re", function, vec![s(pattern), s(subject)])
}

fn search(env: &mut Env, pattern: &str, subject: &str) -> String {
    show(re2(env, "search", pattern, subject))
}

/// The matched text of search(), or "<none>".
fn found(env: &mut Env, function: &str, pattern: &str, subject: &str) -> String {
    match ok(re2(env, function, pattern, subject)) {
        Value::None => "<none>".to_string(),
        Value::Dict(d) => d.borrow().get("match").and_then(|v| v.as_str().map(str::to_string)).expect("match key"),
        other => panic!("unexpected {}", other.type_name()),
    }
}

#[test]
fn search_result_shape() {
    let mut env = Env::new();
    assert_eq!(search(&mut env, "b+", "aabbbcc"), "{'match': 'bbb', 'start': 2, 'end': 5, 'groups': [], 'named': {}}");
    assert_eq!(
        search(&mut env, r"(?P<y>\d{4})-(\d{2})(x)?", "on 2026-12 ok"),
        "{'match': '2026-12', 'start': 3, 'end': 10, 'groups': ['2026', '12', None], 'named': {'y': '2026'}}"
    );
    assert_eq!(
        search(&mut env, r"(?P<a>a)|(?P<b>b)", "xb"),
        "{'match': 'b', 'start': 1, 'end': 2, 'groups': [None, 'b'], 'named': {'a': None, 'b': 'b'}}"
    );
    assert_eq!(search(&mut env, "z", "abc"), "None");
    assert_eq!(search(&mut env, "", "abc"), "{'match': '', 'start': 0, 'end': 0, 'groups': [], 'named': {}}");
    assert_eq!(search(&mut env, "", ""), "{'match': '', 'start': 0, 'end': 0, 'groups': [], 'named': {}}");
    assert_eq!(search(&mut env, "(a)(b)?", "a"), "{'match': 'a', 'start': 0, 'end': 1, 'groups': ['a', None], 'named': {}}");
    assert_eq!(search(&mut env, "()", "a"), "{'match': '', 'start': 0, 'end': 0, 'groups': [''], 'named': {}}");
}

#[test]
fn offsets_are_code_points() {
    let mut env = Env::new();
    assert_eq!(search(&mut env, "b", "ああb"), "{'match': 'b', 'start': 2, 'end': 3, 'groups': [], 'named': {}}");
    assert_eq!(search(&mut env, "い+", "あいいう"), "{'match': 'いい', 'start': 1, 'end': 3, 'groups': [], 'named': {}}");
    assert_eq!(search(&mut env, "x", "😀é日x"), "{'match': 'x', 'start': 3, 'end': 4, 'groups': [], 'named': {}}");
    assert_eq!(search(&mut env, "$", "😀😀"), "{'match': '', 'start': 2, 'end': 2, 'groups': [], 'named': {}}");
    assert_eq!(show(re2(&mut env, "fullmatch", ".*", "日本語")), "{'match': '日本語', 'start': 0, 'end': 3, 'groups': [], 'named': {}}");
}

#[test]
fn match_is_anchored_at_the_start() {
    let mut env = Env::new();
    assert_eq!(found(&mut env, "match", "a", "ab"), "a");
    assert_eq!(found(&mut env, "match", "b", "ab"), "<none>");
    assert_eq!(found(&mut env, "match", "b|ab", "ab"), "ab");
    assert_eq!(found(&mut env, "match", "a|ab", "ab"), "a");
    assert_eq!(found(&mut env, "match", "", "ab"), "");
    assert_eq!(found(&mut env, "match", r"\d+", "123abc"), "123");
    assert_eq!(found(&mut env, "match", r"\d+", "abc123"), "<none>");
    assert_eq!(found(&mut env, "match", "(?m)^b", "a\nb"), "<none>");
    assert_eq!(found(&mut env, "match", "a*?", "aaa"), "");
    assert_eq!(show(re2(&mut env, "match", "(a+)(?P<rest>.*)", "aab")), "{'match': 'aab', 'start': 0, 'end': 3, 'groups': ['aa', 'b'], 'named': {'rest': 'b'}}");
}

#[test]
fn fullmatch_must_cover_everything() {
    let mut env = Env::new();
    assert_eq!(found(&mut env, "fullmatch", "a|ab", "ab"), "ab");
    assert_eq!(found(&mut env, "fullmatch", "a", "ab"), "<none>");
    assert_eq!(found(&mut env, "fullmatch", "a*?", "aaa"), "aaa");
    assert_eq!(found(&mut env, "fullmatch", "", ""), "");
    assert_eq!(found(&mut env, "fullmatch", "", "a"), "<none>");
    assert_eq!(found(&mut env, "fullmatch", r"\d{3}-\d{4}", "123-4567"), "123-4567");
    assert_eq!(found(&mut env, "fullmatch", r"\d{3}-\d{4}", "123-4567\n"), "<none>");
    assert_eq!(found(&mut env, "fullmatch", "a|b|", ""), "");
    assert_eq!(found(&mut env, "fullmatch", "(?i)abc", "ABC"), "ABC");
    // verbose pattern with a trailing comment still works when wrapped
    assert_eq!(found(&mut env, "fullmatch", "(?x) a b # trailing comment", "ab"), "ab");
    assert_eq!(found(&mut env, "fullmatch", "(?x) a b # c\n c", "abc"), "abc");
    assert_eq!(show(re2(&mut env, "fullmatch", "(a)|(b)", "b")), "{'match': 'b', 'start': 0, 'end': 1, 'groups': [None, 'b'], 'named': {}}");
}

#[test]
fn unsupported_constructs() {
    let mut env = Env::new();
    for pattern in [
        r"(a)\1",
        r"(a)(b)\2",
        r"(?P<n>a)(?P=n)",
        "a(?=b)",
        "a(?!b)",
        "(?<=a)b",
        "(?<!a)b",
        "a*+",
        "a++b",
        "a?+",
        "a{2}+",
        "(?>a)",
        "(a)?(?(1)b|c)",
    ] {
        for function in ["search", "match", "fullmatch", "findall"] {
            let m = raises(re2(&mut env, function, pattern, "ab"), "ValueError", "E_REGEX_UNSUPPORTED");
            assert!(m.contains("not support"), "{m}");
        }
        raises(env.call("re", "sub", vec![s(pattern), s(""), s("ab")]), "ValueError", "E_REGEX_UNSUPPORTED");
        raises(env.call("re", "split", vec![s(pattern), s("ab")]), "ValueError", "E_REGEX_UNSUPPORTED");
    }
    // the same characters as literals are fine
    assert_eq!(found(&mut env, "search", r"\\1", r"a\1"), r"\1");
    assert_eq!(found(&mut env, "search", r"[(?=]+", "x(?=y"), "(?=");
    assert_eq!(found(&mut env, "search", r"\(\?=a\)", "(?=a)"), "(?=a)");
    assert_eq!(found(&mut env, "search", r"(?P<n>a)", "a"), "a");
    assert_eq!(found(&mut env, "search", r"(?<n>a)", "a"), "a");
}

#[test]
fn syntax_errors() {
    let mut env = Env::new();
    for pattern in ["(", ")", "[a", "a**", "a*?*", "a{2}{3}", "a+{2}", "*a", "(?a)x", "(?P<n>a", r"\", "a{2,1}", r"\N{DIGIT ONE}", "(?#never closed", "(?P<1>a)", r"[\d-z"] {
        let m = raises(re2(&mut env, "search", pattern, "a"), "ValueError", "E_REGEX_SYNTAX");
        assert!(m.starts_with("invalid regular expression"), "{m}");
    }
    raises(re2(&mut env, "search", &"(".repeat(1000), "a"), "ValueError", "E_REGEX_SYNTAX");
    raises(re2(&mut env, "search", &format!("{}a{}", "(".repeat(5000), ")".repeat(5000)), "a"), "ValueError", "E_REGEX_SYNTAX");
}

#[test]
fn python_syntax_is_bridged() {
    let mut env = Env::new();
    // \Z
    assert_eq!(found(&mut env, "search", r"a\Z", "ba"), "a");
    assert_eq!(found(&mut env, "search", r"a\Z", "a\n"), "<none>");
    assert_eq!(found(&mut env, "search", r"\Aa", "ab"), "a");
    // braces that are not a repetition are literals
    assert_eq!(found(&mut env, "search", "x{", "ax{"), "x{");
    assert_eq!(found(&mut env, "search", "{}", "a{}"), "{}");
    assert_eq!(found(&mut env, "search", "a{b}", "a{b}"), "a{b}");
    assert_eq!(found(&mut env, "search", "a{1,2", "a{1,2"), "a{1,2");
    assert_eq!(found(&mut env, "search", "a{ 2}", "a{ 2}"), "a{ 2}");
    assert_eq!(found(&mut env, "search", "}", "a}"), "}");
    assert_eq!(found(&mut env, "fullmatch", r#"\{"k": \d+\}"#, r#"{"k": 12}"#), r#"{"k": 12}"#);
    // counted repetition forms
    assert_eq!(found(&mut env, "fullmatch", "a{2}", "aa"), "aa");
    assert_eq!(found(&mut env, "fullmatch", "a{2}", "aaa"), "<none>");
    assert_eq!(found(&mut env, "fullmatch", "a{,2}", "aa"), "aa");
    assert_eq!(found(&mut env, "fullmatch", "a{,2}", "aaa"), "<none>");
    assert_eq!(found(&mut env, "fullmatch", "a{2,}", "aaaa"), "aaaa");
    assert_eq!(found(&mut env, "fullmatch", "a{,}", "aaaa"), "aaaa");
    assert_eq!(found(&mut env, "search", "a{1,2}?", "aaa"), "a");
    // character classes: no nesting, no set operations, no POSIX classes
    assert_eq!(found(&mut env, "search", "[[]", "a["), "[");
    assert_eq!(found(&mut env, "fullmatch", "[[a]+", "a[["), "a[[");
    assert_eq!(found(&mut env, "fullmatch", "[a&&b]+", "a&b"), "a&b");
    assert_eq!(found(&mut env, "fullmatch", "[a~~b]+", "a~b"), "a~b");
    assert_eq!(found(&mut env, "fullmatch", "[[:alpha:]]", "a]"), "a]");
    assert_eq!(found(&mut env, "fullmatch", "[]a]+", "]a]"), "]a]");
    assert_eq!(found(&mut env, "fullmatch", "[^]a]+", "bc"), "bc");
    assert_eq!(found(&mut env, "search", "[^]a]", "]a"), "<none>");
    assert_eq!(found(&mut env, "search", r"[\b]", "a\u{8}"), "\u{8}");
    assert_eq!(found(&mut env, "search", r"[\]]", "a]"), "]");
    assert_eq!(found(&mut env, "fullmatch", r"[\w.-]+", "a_b.c-d"), "a_b.c-d");
    assert_eq!(found(&mut env, "fullmatch", r"[a\-z]+", "a-z"), "a-z");
    // escapes
    assert_eq!(found(&mut env, "search", r"\0", "a\0b"), "\0");
    assert_eq!(found(&mut env, "search", r"\012", "a\nb"), "\n");
    assert_eq!(found(&mut env, "search", r"[\0]", "a\0b"), "\0");
    assert_eq!(found(&mut env, "search", r"\x41あ\U0001F600", "Aあ😀"), "Aあ😀");
    assert_eq!(found(&mut env, "search", r"\<a\>", "<a>"), "<a>");
    assert_eq!(found(&mut env, "search", r"\あ\.", "あ."), "あ.");
    assert_eq!(found(&mut env, "search", r"\ \#\@\/\-\=\!", " #@/-=!"), " #@/-=!");
    assert_eq!(found(&mut env, "search", r"\t\n\r\f\v", "\t\n\r\u{c}\u{b}"), "\t\n\r\u{c}\u{b}");
    assert_eq!(found(&mut env, "search", r"\bfoo\b", "a foo b"), "foo");
    assert_eq!(found(&mut env, "search", r"\Bo", "foo"), "o");
    // comments
    assert_eq!(found(&mut env, "search", "a(?#comment)b", "ab"), "ab");
    assert_eq!(found(&mut env, "search", "a(?#comment)+", "aaa"), "aaa");
    // verbose mode
    assert_eq!(found(&mut env, "search", "(?x) a \\  b  # two letters and a space\n c", "a bc"), "a bc");
    assert_eq!(found(&mut env, "search", "(?x)[ ]", "a b"), " ");
    assert_eq!(found(&mut env, "search", "(?x)[#]+", "a##"), "##");
    assert_eq!(found(&mut env, "search", "(?x) a\u{3000}b", "a\u{3000}b"), "a\u{3000}b");
    assert_eq!(found(&mut env, "search", "(?x: a b ) c", "ab c"), "ab c");
    assert_eq!(found(&mut env, "search", "a # b", "a # b"), "a # b");
    // engine extensions that are kept
    assert_eq!(found(&mut env, "search", r"\p{Han}+", "漢字kana"), "漢字");
    assert_eq!(found(&mut env, "search", r"[\p{Hiragana}ー]+", "カタひらーがな"), "ひらーがな");
    assert_eq!(found(&mut env, "search", r"\P{L}+", "ab12cd"), "12");
}

#[test]
fn flags_and_classes() {
    let mut env = Env::new();
    assert_eq!(found(&mut env, "search", "(?i)ABC", "xabcx"), "abc");
    assert_eq!(found(&mut env, "search", "(?i:A)b", "ab"), "ab");
    assert_eq!(found(&mut env, "search", "(?i:A)b", "aB"), "<none>");
    assert_eq!(found(&mut env, "search", ".", "\n"), "<none>");
    assert_eq!(found(&mut env, "search", "(?s).", "\n"), "\n");
    assert_eq!(found(&mut env, "search", "(?m)^b$", "a\nb\nc"), "b");
    assert_eq!(found(&mut env, "search", "^b$", "a\nb\nc"), "<none>");
    assert_eq!(found(&mut env, "search", "(?ims)^B.c$", "a\nb\nc"), "b\nc");
    assert_eq!(found(&mut env, "search", r"\d+", "abc １２３ 45"), "１２３");
    assert_eq!(found(&mut env, "search", r"[0-9]+", "abc １２３ 45"), "45");
    assert_eq!(found(&mut env, "search", r"\w+", "…日本語_x1 "), "日本語_x1");
    assert_eq!(found(&mut env, "search", r"\s+", "a \t\n\u{3000}b"), " \t\n\u{3000}");
    assert_eq!(found(&mut env, "search", r"\S+", " ab "), "ab");
    assert_eq!(found(&mut env, "search", r"\D+", "12ab"), "ab");
    assert_eq!(found(&mut env, "search", r"\W+", "ab, cd"), ", ");
    assert_eq!(found(&mut env, "search", "a.c", "a😀c"), "a😀c");
    assert_eq!(found(&mut env, "search", "<.+?>", "<a><b>"), "<a>");
    assert_eq!(found(&mut env, "search", "<.+>", "<a><b>"), "<a><b>");
    assert_eq!(found(&mut env, "search", "a|b|c", "xcb"), "c");
    // `$` matches only at the very end (documented difference from Python)
    assert_eq!(found(&mut env, "search", "a$", "a"), "a");
    assert_eq!(found(&mut env, "search", "a$", "a\n"), "<none>");
    assert_eq!(found(&mut env, "search", "(?m)a$", "a\n"), "a");
}

fn findall(env: &mut Env, pattern: &str, subject: &str) -> String {
    show(re2(env, "findall", pattern, subject))
}

#[test]
fn findall_group_rules() {
    let mut env = Env::new();
    assert_eq!(findall(&mut env, r"\d+", "a1b22c333"), "['1', '22', '333']");
    assert_eq!(findall(&mut env, r"(\w)=\d", "a=1, b=2"), "['a', 'b']");
    assert_eq!(findall(&mut env, r"(\w)=(\d)", "a=1, b=2"), "[['a', '1'], ['b', '2']]");
    assert_eq!(findall(&mut env, r"(?:\w)=\d", "a=1, b=2"), "['a=1', 'b=2']");
    assert_eq!(findall(&mut env, "(a)|(b)", "ab"), "[['a', ''], ['', 'b']]");
    assert_eq!(findall(&mut env, "(a)?b", "abb"), "['a', '']");
    assert_eq!(findall(&mut env, "(?P<k>a)(b)(c)?", "abab"), "[['a', 'b', ''], ['a', 'b', '']]");
    assert_eq!(findall(&mut env, "z", "abc"), "[]");
    assert_eq!(findall(&mut env, "a", ""), "[]");
    // empty matches: one at each position that is not inside a previous match,
    // and one may directly follow a non-empty match (Python 3.7+)
    assert_eq!(findall(&mut env, "x*", "axb"), "['', 'x', '', '']");
    assert_eq!(findall(&mut env, "", "ab"), "['', '', '']");
    assert_eq!(findall(&mut env, "", ""), "['']");
    assert_eq!(findall(&mut env, "a*", "baac"), "['', 'aa', '', '']");
    assert_eq!(findall(&mut env, r"\b", "ab cd"), "['', '', '', '']");
    assert_eq!(findall(&mut env, "", "日本"), "['', '', '']");
    assert_eq!(findall(&mut env, "(?m)^", "a\nb\n"), "['', '', '']");
    assert_eq!(findall(&mut env, "あ|😀", "あx😀あ"), "['あ', '😀', 'あ']");
    assert_eq!(findall(&mut env, "aa", "aaaaa"), "['aa', 'aa']");
}

fn sub(env: &mut Env, pattern: &str, repl: &str, subject: &str) -> String {
    text(env.call("re", "sub", vec![s(pattern), s(repl), s(subject)]))
}

#[test]
fn sub_replaces() {
    let mut env = Env::new();
    assert_eq!(sub(&mut env, "a", "b", "banana"), "bbnbnb");
    assert_eq!(text(env.call("re", "sub", vec![s("a"), s("b"), s("banana"), i(2)])), "bbnbna");
    assert_eq!(text(env.call_kw("re", "sub", vec![s("a"), s("b"), s("banana")], vec![("count", i(1))])), "bbnana");
    assert_eq!(text(env.call_kw("re", "sub", vec![s("a"), s("b"), s("banana")], vec![("count", i(0))])), "bbnbnb");
    assert_eq!(text(env.call_kw("re", "sub", vec![s("a"), s("b"), s("banana")], vec![("count", i(100))])), "bbnbnb");
    assert_eq!(sub(&mut env, "z", "b", "banana"), "banana");
    assert_eq!(sub(&mut env, "a", "", "banana"), "bnn");
    assert_eq!(sub(&mut env, "a", "b", ""), "");
    assert_eq!(sub(&mut env, r"\s+", " ", "a  b \t\n c"), "a b c");
    assert_eq!(sub(&mut env, "日本", "にほん", "日本語と日本"), "にほん語とにほん");
    // empty matches (Python 3.7+ results)
    assert_eq!(sub(&mut env, "x*", "-", "abxd"), "-a-b--d-");
    assert_eq!(sub(&mut env, "", "-", "abc"), "-a-b-c-");
    assert_eq!(sub(&mut env, "", "-", ""), "-");
    assert_eq!(sub(&mut env, "", "-", "日本"), "-日-本-");
    assert_eq!(text(env.call("re", "sub", vec![s(""), s("-"), s("abc"), i(2)])), "-a-bc");
    assert_eq!(sub(&mut env, r"\b", "|", "ab cd"), "|ab| |cd|");
}

#[test]
fn sub_templates() {
    let mut env = Env::new();
    assert_eq!(sub(&mut env, r"(\w+)@(\w+)", r"\2 at \1", "joe@site"), "site at joe");
    assert_eq!(sub(&mut env, r"(?P<user>\w+)@(?P<host>\w+)", r"\g<host>:\g<user>:\g<1>:\g<0>", "joe@site"), "site:joe:joe:joe@site");
    assert_eq!(sub(&mut env, "(a)", r"\g<1>0", "a"), "a0");
    assert_eq!(sub(&mut env, "(a)", r"\1\1", "a"), "aa");
    assert_eq!(sub(&mut env, "a", r"\\", "a"), "\\");
    assert_eq!(sub(&mut env, "a", r"\\1", "a"), "\\1");
    assert_eq!(sub(&mut env, "a", r"x\ny\tz\r\a\b\f\v", "a"), "x\ny\tz\r\u{7}\u{8}\u{c}\u{b}");
    // `$` and friends are plain text
    assert_eq!(sub(&mut env, "(a)", "$1${1}$$ $0 $name", "a"), "$1${1}$$ $0 $name");
    assert_eq!(sub(&mut env, "(?P<name>a)", "$name ${name}", "a"), "$name ${name}");
    // an unknown escape of a non-letter is kept as written
    assert_eq!(sub(&mut env, "a", r"\.\&\ \-", "a"), r"\.\&\ \-");
    // an unmatched group is replaced by nothing
    assert_eq!(sub(&mut env, "(a)|(b)", r"[\1]", "ab"), "[a][]");
    assert_eq!(sub(&mut env, "(a)|(?P<b>b)", r"[\g<b>]", "ab"), "[][b]");
    // octal forms
    assert_eq!(sub(&mut env, "a", r"\0", "a"), "\0");
    assert_eq!(sub(&mut env, "a", r"\101", "a"), "A");
    assert_eq!(sub(&mut env, "a", r"\0011", "a"), "\u{1}1");
    // two-digit group numbers
    let twelve = "(a)(b)(c)(d)(e)(f)(g)(h)(i)(j)(k)(l)";
    assert_eq!(sub(&mut env, twelve, r"\12\11\1", "abcdefghijkl"), "lka");
    assert_eq!(sub(&mut env, twelve, r"\g<1>2", "abcdefghijkl"), "a2");
    assert_eq!(sub(&mut env, "(.)", "<\\1>", "日本"), "<日><本>");
}

#[test]
fn sub_errors() {
    let mut env = Env::new();
    for repl in [r"\2", r"\9", r"\10", r"\g<2>", r"\g<99999999999999999999999>", r"\g<nope>", r"\g<>", r"\g<1", r"\g", r"\gx", r"\q", r"\d", r"\x41", "abc\\", r"\400", r"\777"] {
        let m = raises(env.call("re", "sub", vec![s("(a)"), s(repl), s("a")]), "ValueError", "E_VALUE");
        assert!(m.contains("invalid replacement"), "{m}");
        // reported even when nothing matches
        raises(env.call("re", "sub", vec![s("(a)"), s(repl), s("zzz")]), "ValueError", "E_VALUE");
    }
    raises(env.call("re", "sub", vec![s("a"), s("b"), s("a"), i(-1)]), "ValueError", "E_VALUE");
    raises(env.call("re", "sub", vec![s("a"), s("b"), s("a"), b(true)]), "TypeError", "E_TYPE");
    raises(env.call("re", "sub", vec![s("a"), s("b"), s("a"), f(1.0)]), "TypeError", "E_TYPE");
    raises(env.call("re", "sub", vec![s("a"), i(1), s("a")]), "TypeError", "E_TYPE");
    raises(env.call("re", "sub", vec![s("a"), s("b"), none()]), "TypeError", "E_TYPE");
    raises(env.call("re", "sub", vec![i(1), s("b"), s("a")]), "TypeError", "E_TYPE");
    raises(env.call("re", "sub", vec![s("a"), s("b")]), "TypeError", "E_ARG_BINDING");
    raises(env.call("re", "sub", vec![s("a"), s("b"), s("a"), i(1), i(0)]), "TypeError", "E_ARG_BINDING");
    raises(env.call_kw("re", "sub", vec![s("a"), s("b"), s("a")], vec![("flags", i(0))]), "TypeError", "E_ARG_BINDING");
}

fn split(env: &mut Env, pattern: &str, subject: &str) -> String {
    show(re2(env, "split", pattern, subject))
}

#[test]
fn split_rules() {
    let mut env = Env::new();
    assert_eq!(split(&mut env, ",", "a,b,,c"), "['a', 'b', '', 'c']");
    assert_eq!(split(&mut env, ",", ",a,"), "['', 'a', '']");
    assert_eq!(split(&mut env, ",", "abc"), "['abc']");
    assert_eq!(split(&mut env, ",", ""), "['']");
    assert_eq!(split(&mut env, r"\s*,\s*", "a , b,c ,  d"), "['a', 'b', 'c', 'd']");
    assert_eq!(show(env.call("re", "split", vec![s(","), s("a,b,,c"), i(1)])), "['a', 'b,,c']");
    assert_eq!(show(env.call_kw("re", "split", vec![s(","), s("a,b,,c")], vec![("maxsplit", i(2))])), "['a', 'b', ',c']");
    assert_eq!(show(env.call("re", "split", vec![s(","), s("a,b,,c"), i(99)])), "['a', 'b', '', 'c']");
    // captured groups appear in the result; unmatched groups are None
    assert_eq!(split(&mut env, "(,)", "a,b"), "['a', ',', 'b']");
    assert_eq!(split(&mut env, "(a)|(b)", "xay"), "['x', 'a', None, 'y']");
    assert_eq!(split(&mut env, r"(-)(\d)?", "a-1b-c"), "['a', '-', '1', 'b', '-', None, 'c']");
    // empty matches split too (Python 3.7+)
    assert_eq!(split(&mut env, "x*", "axbc"), "['', 'a', '', 'b', 'c', '']");
    assert_eq!(split(&mut env, r"\b", "a b"), "['', 'a', ' ', 'b', '']");
    assert_eq!(split(&mut env, "", "日本"), "['', '日', '本', '']");
    assert_eq!(show(env.call("re", "split", vec![s(""), s("abc"), i(2)])), "['', 'a', 'bc']");
    raises(env.call("re", "split", vec![s(","), s("a"), i(-1)]), "ValueError", "E_VALUE");
    raises(env.call("re", "split", vec![s(","), s("a"), s("1")]), "TypeError", "E_TYPE");
    raises(env.call("re", "split", vec![s(",")]), "TypeError", "E_ARG_BINDING");
    raises(env.call("re", "split", vec![s(","), i(1)]), "TypeError", "E_TYPE");
}

#[test]
fn argument_errors() {
    let mut env = Env::new();
    for function in ["search", "match", "fullmatch", "findall"] {
        raises(env.call("re", function, vec![s("a")]), "TypeError", "E_ARG_BINDING");
        raises(env.call("re", function, vec![s("a"), s("a"), i(0)]), "TypeError", "E_ARG_BINDING");
        raises(env.call("re", function, vec![i(1), s("a")]), "TypeError", "E_TYPE");
        raises(env.call("re", function, vec![s("a"), i(1)]), "TypeError", "E_TYPE");
        raises(env.call("re", function, vec![s("a"), none()]), "TypeError", "E_TYPE");
        raises(env.call_kw("re", function, vec![s("a"), s("a")], vec![("flags", i(2))]), "TypeError", "E_ARG_BINDING");
        ok(env.call_kw("re", function, vec![], vec![("text", s("a")), ("pattern", s("a"))]));
    }
}

#[test]
fn pathological_patterns_stay_linear() {
    let mut env = Env::new();
    let started = std::time::Instant::now();
    let long_a = "a".repeat(50_000);
    assert_eq!(found(&mut env, "search", "(a*)*b", &long_a), "<none>");
    assert_eq!(found(&mut env, "match", "(a+)+$", &format!("{long_a}!")), "<none>");
    assert_eq!(found(&mut env, "fullmatch", "(a|aa)+", &format!("{long_a}!")), "<none>");
    assert_eq!(found(&mut env, "search", "(x+x+)+y", &"x".repeat(50_000)), "<none>");
    assert_eq!(found(&mut env, "fullmatch", "(a|a)*", &long_a).len(), 50_000);
    assert_eq!(findall(&mut env, "(a*)*b", &long_a), "[]");
    assert_eq!(sub(&mut env, "(a*)*b", "x", &long_a), long_a);
    assert_eq!(found(&mut env, "search", &format!("{}{}", "a?".repeat(30), "a".repeat(30)), &"a".repeat(30)).len(), 30);
    assert!(started.elapsed() < std::time::Duration::from_secs(60), "took {:?}", started.elapsed());
}

#[test]
fn pattern_size_limits() {
    let mut env = Env::new();
    let m = raises(re2(&mut env, "search", &"a".repeat(16 * 1024 + 1), "a"), "ValueError", "E_REGEX_TOO_LARGE");
    assert!(m.contains("too large"), "{m}");
    ok(re2(&mut env, "search", &"a".repeat(16 * 1024), "a"));
    raises(re2(&mut env, "search", "((a{100}){100}){100}", "a"), "ValueError", "E_REGEX_TOO_LARGE");
    raises(re2(&mut env, "search", r"\w{5000}", "a"), "ValueError", "E_REGEX_TOO_LARGE");
    raises(re2(&mut env, "fullmatch", "a{99999999999}", "a"), "ValueError", "E_REGEX_SYNTAX");
}

#[test]
fn compiled_patterns_are_cached_and_evicted() {
    let mut env = Env::new();
    for round in 0..3 {
        for n in 0..40 {
            let pattern = format!("x{n}y+");
            assert_eq!(found(&mut env, "search", &pattern, &format!("ax{n}yyb")), format!("x{n}yy"), "round {round}");
            assert_eq!(found(&mut env, "fullmatch", &pattern, &format!("x{n}y")), format!("x{n}y"));
        }
    }
    // a cached pattern costs less fuel than its first use
    let mut env = Env::new();
    ok(re2(&mut env, "search", "cache-me-[0-9]+", "x"));
    let first = env.meter.fuel_used();
    ok(re2(&mut env, "search", "cache-me-[0-9]+", "x"));
    let second = env.meter.fuel_used() - first;
    assert!(second < first, "{second} < {first}");
    // an invalid pattern fails every time
    for _ in 0..3 {
        raises(re2(&mut env, "search", "(", "x"), "ValueError", "E_REGEX_SYNTAX");
    }
}

#[test]
fn result_and_fuel_limits() {
    let mut env = Env::with_limits(Limits { max_str_code_points: 10, ..Limits::default() });
    assert_eq!(sub(&mut env, "a", "bb", "aaaaa"), "bbbbbbbbbb");
    limit(env.call("re", "sub", vec![s("a"), s("bbb"), s("aaaaa")]), LimitKind::Memory);
    limit(env.call("re", "sub", vec![s("(a+)"), s(r"\1\1\1"), s("aaaaa")]), LimitKind::Memory);
    let mut env = Env::with_limits(Limits { max_list_items: 3, ..Limits::default() });
    assert_eq!(findall(&mut env, "a", "aaa"), "['a', 'a', 'a']");
    limit(re2(&mut env, "findall", "a", "aaaa"), LimitKind::Memory);
    limit(re2(&mut env, "split", ",", "a,b,c,d"), LimitKind::Memory);
    limit(re2(&mut env, "split", "(,)", "a,b,c"), LimitKind::Memory);
    assert_eq!(split(&mut env, ",", "a,b,c"), "['a', 'b', 'c']");
    let mut env = Env::with_limits(Limits { fuel_instructions: 3000, ..Limits::default() });
    limit(re2(&mut env, "search", "a", &"b".repeat(10_000)), LimitKind::Fuel);
    let mut env = Env::with_limits(Limits { fuel_instructions: 5000, ..Limits::default() });
    limit(re2(&mut env, "findall", "", &"b".repeat(4000)), LimitKind::Fuel);
    // a cancelled run stops inside a long iteration
    let mut env = Env::new();
    env.meter.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    limit(re2(&mut env, "findall", "b", &"b".repeat(100_000)), LimitKind::Deadline);
}
