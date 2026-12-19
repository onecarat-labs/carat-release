//! str / list / dict: indexing, slicing, methods; built-in functions.
mod common;
use carat_vm::ExcKind;
use common::*;

#[test]
fn str_is_measured_in_code_points() {
    check_exprs(&[
        ("len('日本語')", "3"),
        ("len('👍🏽')", "2"),
        ("len('')", "0"),
        ("len('abc')", "3"),
        ("'日本語'[1]", "本"),
        ("'日本語'[-1]", "語"),
        ("'abc'[0]", "a"),
        ("'abc'[-3]", "a"),
        ("'a👍b'[1]", "👍"),
        ("'a👍b'[2]", "b"),
    ]);
}

#[test]
fn slicing() {
    check_exprs(&[
        ("'abcdef'[1:4]", "bcd"),
        ("'abcdef'[::-1]", "fedcba"),
        ("'abcdef'[::2]", "ace"),
        ("'abcdef'[-2:]", "ef"),
        ("'abcdef'[:2]", "ab"),
        ("'abcdef'[10:]", ""),
        ("'abcdef'[-100:2]", "ab"),
        ("'abcdef'[4:1:-1]", "edc"),
        ("'abcdef'[4:1]", ""),
        ("'abcdef'[:]", "abcdef"),
        ("'abcdef'[5:0:-2]", "fdb"),
        ("'日本語テキスト'[1:5:2]", "本テ"),
        ("'日本語'[::-1]", "語本日"),
        ("'日本語'[1:]", "本語"),
        ("'日本語'[:-1]", "日本"),
        ("'日本語テキスト'[2:4]", "語テ"),
        ("[1, 2, 3, 4, 5][1:4]", "[2, 3, 4]"),
        ("[1, 2, 3, 4, 5][::-2]", "[5, 3, 1]"),
        ("[1, 2, 3][5:]", "[]"),
        ("[1, 2, 3][:-1]", "[1, 2]"),
        ("[1, 2, 3][None:2]", "[1, 2]"),
        ("[1, 2, 3][-2:]", "[2, 3]"),
        ("[1, 2, 3][::1]", "[1, 2, 3]"),
        ("[1, 2, 3][2:0:-1]", "[3, 2]"),
        ("[1, 2, 3][-9223372036854775807 - 1:9223372036854775807]", "[1, 2, 3]"),
        ("[1, 2, 3][::-9223372036854775807 - 1]", "[3]"),
        ("[1, 2, 3][::9223372036854775807]", "[1]"),
        ("'abc'[-9223372036854775807 - 1:9223372036854775807:9223372036854775807]", "a"),
    ]);
    exprs_raise(&["'abc'[::0]", "[1][::0]"], ExcKind::ValueError, "E_VALUE");
    exprs_raise(&["'abc'['a':]", "[1][:1.5]", "{'a': 1}[0:1]", "5[1:2]", "[1][True:]"], ExcKind::TypeError, "E_TYPE");
    // A slice is a new list.
    check("a = [1, 2, 3]\nb = a[:]\nb.append(4)\nprint(a, b)\n", "[1, 2, 3] [1, 2, 3, 4]");
}

#[test]
fn index_errors() {
    exprs_raise(
        &[
            "'abc'[3]",
            "'abc'[-4]",
            "[1][1]",
            "[1][-2]",
            "[][0]",
            "''[0]",
            "[1, 2, 3][-9223372036854775807 - 1]",
            "[1][9223372036854775807]",
        ],
        ExcKind::IndexError,
        "E_INDEX",
    );
    exprs_raise(&["{'a': 1}['b']", "{}['']"], ExcKind::KeyError, "E_KEY");
    exprs_raise(
        &["{'a': 1}[1]", "[1]['a']", "'abc'[1.0]", "'abc'[True]", "5[0]", "None[0]", "[1][None]", "1.5['a']"],
        ExcKind::TypeError,
        "E_TYPE",
    );
    raises("k = 1\nd = {k: 2}\n", ExcKind::TypeError, "E_TYPE");
    raises("d = {}\nk = 1\nd[k] = 2\n", ExcKind::TypeError, "E_TYPE");
    raises("a = [1]\na[1] = 2\n", ExcKind::IndexError, "E_INDEX");
    raises("a = [1]\na['x'] = 2\n", ExcKind::TypeError, "E_TYPE");
    raises("s = 'abc'\ns[0] = 'x'\n", ExcKind::TypeError, "E_TYPE");
    raises("x = 5\nx[0] = 1\n", ExcKind::TypeError, "E_TYPE");
}

#[test]
fn concatenation_and_repetition() {
    check_exprs(&[
        ("'a' + 'b'", "ab"),
        ("'ab' * 3", "ababab"),
        ("3 * 'ab'", "ababab"),
        ("'ab' * 0", ""),
        ("'ab' * -1", ""),
        ("'日' * 2", "日日"),
        ("[1, 2] * 2", "[1, 2, 1, 2]"),
        ("2 * [0]", "[0, 0]"),
        ("[1] * 0", "[]"),
        ("[1] * -5", "[]"),
        ("[1] + [2]", "[1, 2]"),
        ("[] + []", "[]"),
        ("len('ab' * 1000)", "2000"),
    ]);
}

#[test]
fn text_of_values() {
    check_exprs(&[
        ("str(1.0)", "1.0"),
        ("str(True)", "True"),
        ("str(None)", "None"),
        ("str([1, 'a'])", "[1, 'a']"),
        ("repr('a')", "'a'"),
        ("repr(\"it's\")", "\"it's\""),
        ("str({'a': [1, 2.5, None, True]})", "{'a': [1, 2.5, None, True]}"),
        ("str(1e16)", "1e+16"),
        ("str(1e-5)", "1e-05"),
        ("str(-0.0)", "-0.0"),
        ("str(123456789.125)", "123456789.125"),
        ("str(float('inf'))", "inf"),
        ("str('x')", "x"),
        ("str()", ""),
        ("repr(1.5)", "1.5"),
        ("repr([])", "[]"),
        ("repr('a\\nb')", "'a\\nb'"),
        ("[1.0, 'x', None, True, {'k': 2.5}]", "[1.0, 'x', None, True, {'k': 2.5}]"),
        ("{}", "{}"),
        ("100000000000000000000.0", "1e+20"),
        ("0.1 * 3", "0.30000000000000004"),
    ]);
}

#[test]
fn print_goes_to_host_stdout() {
    assert_eq!(out("print(1, 'a', sep='-', end='!')\nprint()\nprint('x', end='')\nprint('y')\n"), "1-a!\nxy\n");
    assert_eq!(out("print(1, 2, 3, sep='')\nprint('a', 'b', sep=', ')\n"), "123\na, b\n");
    assert_eq!(out("print(None, True, 1.5, [1], {'a': 1})\n"), "None True 1.5 [1] {'a': 1}\n");
    raises("print(1, foo=2)\n", ExcKind::TypeError, "E_ARG_BINDING");
    raises("print(1, sep=1)\n", ExcKind::TypeError, "E_TYPE");
    raises("print(1, end=None)\n", ExcKind::TypeError, "E_TYPE");
}

#[test]
fn str_split_join_strip() {
    check_exprs(&[
        ("'a,b,c'.split(',')", "['a', 'b', 'c']"),
        ("'  a b  c '.split()", "['a', 'b', 'c']"),
        ("'a b  c '.split(None, 1)", "['a', 'b  c ']"),
        ("' a b '.split(None, 0)", "['a b ']"),
        ("'a\\tb\\nc'.split()", "['a', 'b', 'c']"),
        ("'a\\u3000b'.split()", "['a', 'b']"),
        ("'a,b,c'.split(',', 1)", "['a', 'b,c']"),
        ("'a,b,c'.split(',', 0)", "['a,b,c']"),
        ("'a,b,c'.split(',', -1)", "['a', 'b', 'c']"),
        ("'a,b,c'.split(sep=',', maxsplit=1)", "['a', 'b,c']"),
        ("''.split()", "[]"),
        ("'   '.split()", "[]"),
        ("''.split(',')", "['']"),
        ("'a,,b'.split(',')", "['a', '', 'b']"),
        ("',a,'.split(',')", "['', 'a', '']"),
        ("'a b'.split(maxsplit=0)", "['a b']"),
        ("'a--b--c'.split('--')", "['a', 'b', 'c']"),
        ("'a\\nb\\r\\nc\\rd\\n'.splitlines()", "['a', 'b', 'c', 'd']"),
        ("''.splitlines()", "[]"),
        ("'a\\n\\nb'.splitlines()", "['a', '', 'b']"),
        ("'\\n'.splitlines()", "['']"),
        ("'abc'.splitlines()", "['abc']"),
        ("','.join(['a', 'b'])", "a,b"),
        ("''.join([])", ""),
        ("'--'.join(['x'])", "x"),
        ("'、'.join(['日', '本'])", "日、本"),
        ("repr('  x  '.strip())", "'x'"),
        ("repr('  x  '.lstrip())", "'x  '"),
        ("repr('  x  '.rstrip())", "'  x'"),
        ("'xxaxx'.strip('x')", "a"),
        ("'xyaxy'.strip('yx')", "a"),
        ("'xxaxx'.lstrip('x')", "axx"),
        ("'xxaxx'.rstrip('x')", "xxa"),
        ("repr('\\n\\t x\\r\\n'.strip())", "'x'"),
        ("repr(' x '.strip(None))", "'x'"),
        ("repr('　x　'.strip())", "'x'"),
    ]);
    exprs_raise(&["'a'.split('')", "'a b'.split('', 1)"], ExcKind::ValueError, "E_VALUE");
}

#[test]
fn str_search_and_case() {
    check_exprs(&[
        ("'abab'.replace('a', 'x')", "xbxb"),
        ("'abab'.replace('a', 'x', 1)", "xbab"),
        ("'abab'.replace('a', 'x', 0)", "abab"),
        ("'abab'.replace('ab', '')", ""),
        ("'abc'.replace('', '-')", "-a-b-c-"),
        ("'abc'.replace('', '-', 2)", "-a-bc"),
        ("'aaa'.replace('aa', 'b')", "ba"),
        ("'abc'.replace('x', 'y')", "abc"),
        ("'a'.replace('a', 'b', 9223372036854775807)", "b"),
        ("'abc'.startswith('ab')", "True"),
        ("'abc'.startswith('bc')", "False"),
        ("'abc'.startswith('')", "True"),
        ("'abc'.endswith('bc')", "True"),
        ("'abc'.endswith('ab')", "False"),
        ("'abcabc'.find('c')", "2"),
        ("'abcabc'.find('c', 3)", "5"),
        ("'abc'.find('x')", "-1"),
        ("'日本語'.find('語')", "2"),
        ("'日本語日本語'.find('本', 2)", "4"),
        ("'abc'.find('')", "0"),
        ("'abc'.find('', 3)", "3"),
        ("'abc'.find('', 4)", "-1"),
        ("'abcabc'.find('b', -2)", "4"),
        ("'abc'.find('b', -9223372036854775807 - 1)", "1"),
        ("'aaa'.count('a')", "3"),
        ("'aaaa'.count('aa')", "2"),
        ("'abc'.count('')", "4"),
        ("'abc'.count('z')", "0"),
        ("'AbC'.lower()", "abc"),
        ("'AbC'.upper()", "ABC"),
        ("'Ａ'.lower()", "ａ"),
        ("'123'.isdigit()", "True"),
        ("''.isdigit()", "False"),
        ("'１２'.isdigit()", "False"),
        ("'12a'.isdigit()", "False"),
        ("'-1'.isdigit()", "False"),
        ("'42'.zfill(5)", "00042"),
        ("'-42'.zfill(5)", "-0042"),
        ("'+4'.zfill(4)", "+004"),
        ("'abc'.zfill(2)", "abc"),
        ("'x'.zfill(-5)", "x"),
        ("''.zfill(2)", "00"),
    ]);
}

#[test]
fn str_method_errors() {
    exprs_raise(
        &[
            "','.join([1])",
            "','.join('ab')",
            "'a'.strip(1)",
            "'abc'.find(1)",
            "'a'.split(1)",
            "'a'.replace('a', 1)",
            "'a'.zfill('1')",
            "'a'.startswith(1)",
            "'a'.find('a', 'b')",
            "'a'.count(None)",
        ],
        ExcKind::TypeError,
        "E_TYPE",
    );
    exprs_raise(
        &[
            "'a'.upper(1)",
            "'a'.split(sepp=',')",
            "'a'.replace('a')",
            "'a'.split(',', 1, 2)",
            "'a'.split(',', sep=',')",
            "'a'.join()",
            "'a'.isdigit(x=1)",
        ],
        ExcKind::TypeError,
        "E_ARG_BINDING",
    );
    exprs_raise(&["'a'.nosuch()", "'a'.append('b')", "'a'.keys()"], ExcKind::AttributeError, "E_ATTRIBUTE");
    raises("x = 5\nx.foo()\n", ExcKind::AttributeError, "E_ATTRIBUTE");
    raises("x = None\nx.strip()\n", ExcKind::AttributeError, "E_ATTRIBUTE");
    raises("x = 1.5\ny = (x + 1).real()\n", ExcKind::AttributeError, "E_ATTRIBUTE");
    raises("x = 'abc'\ny = x.upper\n", ExcKind::AttributeError, "E_ATTRIBUTE");
}

#[test]
fn str_format_method() {
    check_exprs(&[
        ("'{} {}'.format(1, 'a')", "1 a"),
        ("'{1} {0}'.format(1, 2)", "2 1"),
        ("'{0}{0}'.format('x')", "xx"),
        ("'{name}={v:.2f}'.format(name='x', v=1.5)", "x=1.50"),
        ("'{{}}'.format()", "{}"),
        ("'{{{}}}'.format(1)", "{1}"),
        ("'{:>5}|'.format('a')", "    a|"),
        ("'{:05d}'.format(42)", "00042"),
        ("'{0:,} / {1:.1%}'.format(1234567, 0.5)", "1,234,567 / 50.0%"),
        ("'no fields'.format(1, 2)", "no fields"),
        ("'{}'.format([1, 'a'])", "[1, 'a']"),
        ("'{} and {k}'.format(1, k=None)", "1 and None"),
    ]);
    exprs_raise(&["'{} {}'.format(1)", "'{3}'.format(1)"], ExcKind::IndexError, "E_INDEX");
    exprs_raise(&["'{x}'.format()", "'{x}'.format(1)"], ExcKind::KeyError, "E_KEY");
    exprs_raise(
        &[
            "'{'.format()",
            "'}'.format()",
            "'{} {0}'.format(1)",
            "'{0} {}'.format(1)",
            "'{0.a}'.format(1)",
            "'{0[0]}'.format([1])",
            "'{!r}'.format(1)",
            "'{:{}}'.format(1, 2)",
            "'{:d}'.format('a')",
            "'{:q}'.format(1)",
            "'{:.2d}'.format(1)",
        ],
        ExcKind::ValueError,
        "E_VALUE",
    );
}

#[test]
fn list_methods() {
    check(
        r#"
a = [3, 1, 2]
a.append(4)
a.extend([5, 6])
a.insert(0, 0)
a.insert(-1, 9)
a.insert(100, 7)
a.insert(-100, -1)
print(a)
print(a.pop(), a.pop(0), a.pop(-2))
print(a)
a.remove(4)
print(a)
print(a.index(2), a.count(3), a.count(99))
a.sort()
print(a)
a.sort(reverse=True)
print(a)
a.reverse()
print(a)
b = a.copy()
b.append(0)
print(a, b)
print(a.append(1), a.clear(), a)
c = [1, 1.0, "1", [1], True]
print(c.count(1), c.index("1"), c.index([1]), c.index(True))
c.remove(1)
print(c)
"#,
        "[-1, 0, 3, 1, 2, 4, 5, 9, 6, 7]\n7 -1 9\n[0, 3, 1, 2, 4, 5, 6]\n[0, 3, 1, 2, 5, 6]\n3 1 0\n[0, 1, 2, 3, 5, 6]\n[6, 5, 3, 2, 1, 0]\n[0, 1, 2, 3, 5, 6]\n[0, 1, 2, 3, 5, 6] [0, 1, 2, 3, 5, 6, 0]\nNone None []\n2 2 3 4\n[1.0, '1', [1], True]",
    );
    exprs_raise(
        &["[].pop()", "[1].pop(1)", "[1].pop(-2)", "[1].pop(9223372036854775807)"],
        ExcKind::IndexError,
        "E_INDEX",
    );
    exprs_raise(&["[1].remove(2)", "[1].index(2)", "[True].index(1)"], ExcKind::ValueError, "E_VALUE");
    exprs_raise(
        &[
            "[1].extend(1)",
            "[1].extend('ab')",
            "[1].insert('a', 1)",
            "[1].pop('a')",
            "[1, 'a'].sort()",
            "[1].sort(reverse=1)",
            "[[1]].sort(by=1.5)",
            "[1].sort(by='k')",
            "[{'k': 1}].sort(by=0)",
        ],
        ExcKind::TypeError,
        "E_TYPE",
    );
    exprs_raise(
        &[
            "[1].append()",
            "[1].append(1, 2)",
            "[1].sort(True)",
            "[1].sort(key=1)",
            "[1].copy(1)",
            "[1].reverse(x=1)",
            "[].insert(0)",
        ],
        ExcKind::TypeError,
        "E_ARG_BINDING",
    );
    exprs_raise(&["[1].push(2)", "[1].get(0)", "[1].add(2)"], ExcKind::AttributeError, "E_ATTRIBUTE");
}

#[test]
fn sorting() {
    check_exprs(&[
        ("sorted([3, 1, 2])", "[1, 2, 3]"),
        ("sorted([3, 1.5, 2])", "[1.5, 2, 3]"),
        ("sorted([3, 1, 2], reverse=True)", "[3, 2, 1]"),
        ("sorted('cab')", "['a', 'b', 'c']"),
        ("sorted({'b': 1, 'a': 2})", "['a', 'b']"),
        ("sorted([])", "[]"),
        ("sorted([None])", "[None]"),
        ("sorted(['b', 'A', 'a', 'B'])", "['A', 'B', 'a', 'b']"),
        ("sorted([[2, 'x'], [1, 'y'], [1, 'a']])", "[[1, 'a'], [1, 'y'], [2, 'x']]"),
        (
            "sorted([{'n': 2, 'k': 'b'}, {'n': 1, 'k': 'a'}], by='n')",
            "[{'n': 1, 'k': 'a'}, {'n': 2, 'k': 'b'}]",
        ),
        ("sorted([[2, 'b'], [1, 'a']], by=0)", "[[1, 'a'], [2, 'b']]"),
        ("sorted([[2, 'b'], [1, 'a']], by=-1)", "[[1, 'a'], [2, 'b']]"),
        // Stable, also with reverse=True (equal keys keep their original order).
        ("sorted([[1, 'b'], [0, 'a'], [1, 'a']], by=0)", "[[0, 'a'], [1, 'b'], [1, 'a']]"),
        ("sorted([[1, 'b'], [0, 'a'], [1, 'a']], by=0, reverse=True)", "[[1, 'b'], [1, 'a'], [0, 'a']]"),
        ("sorted([5, 3, 9, 1, 7, 2, 8, 6, 4, 0, 11, 10])", "[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]"),
        ("sorted([x * 7919 % 101 for x in range(101)]) == range(101)", "True"),
        ("sorted([x * 7919 % 101 for x in range(101)], reverse=True) == range(100, -1, -1)", "True"),
        ("len(sorted([float('nan'), 1.0, float('nan'), 0.5]))", "4"),
    ]);
    check("a = [3, 1, 2]\nb = sorted(a)\nprint(a, b)\n", "[3, 1, 2] [1, 2, 3]");
    check(
        "rows = [{'n': 'b', 'v': 2}, {'n': 'a', 'v': 2}, {'n': 'c', 'v': 1}]\nrows.sort(by='v')\nprint([r['n'] for r in rows])\nrows.sort(by='n', reverse=True)\nprint([r['n'] for r in rows])\n",
        "['c', 'b', 'a']\n['c', 'b', 'a']",
    );
    exprs_raise(
        &[
            "sorted([1, 'a'])",
            "sorted([None, None])",
            "sorted(5)",
            "sorted([1], reverse='x')",
            "sorted([{'a': 1}, {'a': 'x'}], by='a')",
            "sorted([1, 2], by='a')",
        ],
        ExcKind::TypeError,
        "E_TYPE",
    );
    exprs_raise(&["sorted([{'a': 1}], by='b')"], ExcKind::KeyError, "E_KEY");
    exprs_raise(&["sorted([[1]], by=3)"], ExcKind::IndexError, "E_INDEX");
    exprs_raise(&["sorted([1], key=1)", "sorted([1], True)", "sorted()"], ExcKind::TypeError, "E_ARG_BINDING");
}

#[test]
fn dict_basics_and_methods() {
    check(
        r#"
d = {"a": 1, "b": 2}
print(d.get("a"), d.get("z"), d.get("z", 0))
print(d.keys(), d.values(), d.items())
print(d.pop("a"), d.pop("zz", "dflt"))
d.update({"c": 3, "b": 20})
print(d)
print(d.setdefault("c", 0), d.setdefault("e", 5), d.setdefault("n"), d)
e = d.copy()
e["x"] = 1
print(len(d), len(e))
d.clear()
print(d, len(d))
d["k"] = 1
d["k"] = 2
d["j"] = 3
del d["k"]
print(d)
order = {"z": 1, "a": 2, "m": 3}
order["z"] = 9
order["b"] = 4
for k in order:
    print(k, order[k])
print({"a": 1, "a": 2})
ks = order.keys()
ks.append("new")
print(len(order), len(ks))
print({"日本": 1}["日本"])
"#,
        "1 None 0\n['a', 'b'] [1, 2] [['a', 1], ['b', 2]]\n1 dflt\n{'b': 20, 'c': 3}\n3 5 None {'b': 20, 'c': 3, 'e': 5, 'n': None}\n4 5\n{} 0\n{'j': 3}\nz 9\na 2\nm 3\nb 4\n{'a': 2}\n4 5\n1",
    );
    exprs_raise(&["{}.pop('zz')"], ExcKind::KeyError, "E_KEY");
    raises("d = {'a': 1}\ndel d['nokey']\n", ExcKind::KeyError, "E_KEY");
    exprs_raise(
        &["{}.get(1)", "{}.pop(1)", "{}.setdefault(None)", "{}.update([1])", "{}.update(1)"],
        ExcKind::TypeError,
        "E_TYPE",
    );
    exprs_raise(
        &["{}.get()", "{}.keys(1)", "{}.pop()", "{}.update()", "{}.get('a', 1, 2)"],
        ExcKind::TypeError,
        "E_ARG_BINDING",
    );
    exprs_raise(&["{}.append(1)", "{}.has_key('a')"], ExcKind::AttributeError, "E_ATTRIBUTE");
    raises("d = {'a': 1}\ndel d[0]\n", ExcKind::TypeError, "E_TYPE");
    raises("a = [1]\ndel a[5]\n", ExcKind::IndexError, "E_INDEX");
    raises("a = 'abc'\ndel a[0]\n", ExcKind::TypeError, "E_TYPE");
    check("a = [1, 2, 3]\ndel a[0]\ndel a[-1]\nprint(a)\n", "[2]");
}

#[test]
fn conversions() {
    check_exprs(&[
        ("int('42')", "42"),
        ("int(' -1_000 ')", "-1000"),
        ("int('+7')", "7"),
        ("int('007')", "7"),
        ("int('-9223372036854775808')", "-9223372036854775808"),
        ("int('9223372036854775807')", "9223372036854775807"),
        ("int(3.9)", "3"),
        ("int(-3.9)", "-3"),
        ("int(-0.5)", "0"),
        ("int(1e18)", "1000000000000000000"),
        ("int(True)", "1"),
        ("int()", "0"),
        ("int(5)", "5"),
        ("float('1.5')", "1.5"),
        ("float('1e3')", "1000.0"),
        ("float(' inf ')", "inf"),
        ("float('-Infinity')", "-inf"),
        ("float('nan')", "nan"),
        ("float('NaN')", "nan"),
        ("float(2)", "2.0"),
        ("float('1_0.5')", "10.5"),
        ("float()", "0.0"),
        ("float('.5')", "0.5"),
        ("float('5.')", "5.0"),
        ("float('-1E-2')", "-0.01"),
        ("float('  3  ')", "3.0"),
        ("bool()", "False"),
        ("bool([0])", "True"),
        ("bool('')", "False"),
        ("bool(0.0)", "False"),
        ("bool(None)", "False"),
        ("bool('False')", "True"),
        ("bool({})", "False"),
        ("list('ab')", "['a', 'b']"),
        ("list('日本')", "['日', '本']"),
        ("list({'x': 1})", "['x']"),
        ("list()", "[]"),
        ("list([1, 2])", "[1, 2]"),
        ("dict([['a', 1], ['b', 2]])", "{'a': 1, 'b': 2}"),
        ("dict()", "{}"),
        ("dict({'a': 1})", "{'a': 1}"),
        ("dict([['a', 1], ['a', 2]])", "{'a': 2}"),
    ]);
    check(
        "a = [1]\nb = list(a)\nb.append(2)\nd = {'k': a}\ne = dict(d)\ne['z'] = 0\ne['k'].append(9)\nprint(a, b, d, e)\n",
        "[1, 9] [1, 2] {'k': [1, 9]} {'k': [1, 9], 'z': 0}",
    );
    exprs_raise(
        &[
            "int('abc')",
            "int('1.5')",
            "int('')",
            "int('1__0')",
            "int('_1')",
            "int('1_')",
            "int('0x10')",
            "int('１２')",
            "int('- 1')",
            "int(float('nan'))",
            "float('abc')",
            "float('1e')",
            "float('')",
            "float('1__0')",
            "float('_1.0')",
            "float('1._5')",
            "float('.')",
            "float('1e5.5')",
            "float('in')",
            "dict([['a']])",
            "dict([1])",
            "dict(['ab'])",
        ],
        ExcKind::ValueError,
        "E_VALUE",
    );
    exprs_raise(
        &[
            "int(float('inf'))",
            "int(1e19)",
            "int(-1e19)",
            "int(9223372036854775808.0)",
            "int('9223372036854775808')",
            "int('-9223372036854775809')",
        ],
        ExcKind::OverflowError,
        "E_INT_OVERFLOW",
    );
    exprs_raise(
        &[
            "int([])",
            "int(None)",
            "float([])",
            "float(None)",
            "dict([[1, 2]])",
            "list(5)",
            "list(None)",
            "dict(5)",
            "dict('ab')",
        ],
        ExcKind::TypeError,
        "E_TYPE",
    );
    exprs_raise(
        &["int('1', 2)", "int(1, base=2)", "float(1, 2)", "str(1, 2)", "list(1, 2)", "dict(a=1)", "bool(1, 2)"],
        ExcKind::TypeError,
        "E_ARG_BINDING",
    );
}

#[test]
fn numeric_and_sequence_builtins() {
    check_exprs(&[
        ("len([1, 2])", "2"),
        ("len({'a': 1})", "1"),
        ("abs(-3)", "3"),
        ("abs(-2.5)", "2.5"),
        ("abs(-0.0)", "0.0"),
        ("min(3, 1, 2)", "1"),
        ("max([1, 5, 2])", "5"),
        ("min('b', 'a')", "a"),
        ("max(1, 2.5)", "2.5"),
        ("max(2, 2.0)", "2"),
        ("min(2.0, 2)", "2.0"),
        ("max([1, 2], [1, 3])", "[1, 3]"),
        ("max([7])", "7"),
        ("min([None])", "None"),
        ("sum([1, 2, 3])", "6"),
        ("sum([1, 2.5])", "3.5"),
        ("sum([])", "0"),
        ("sum([], 10)", "10"),
        ("sum([1, 2], 0.5)", "3.5"),
        ("sum([0.1] * 10)", "1.0"),
        ("sum([1e100, 1.0, -1e100])", "1.0"),
        ("sum([1, 2], start=10)", "13"),
        ("sum(range(101))", "5050"),
        ("range(3)", "[0, 1, 2]"),
        ("range(1, 4)", "[1, 2, 3]"),
        ("range(10, 0, -3)", "[10, 7, 4, 1]"),
        ("range(0)", "[]"),
        ("range(5, 1)", "[]"),
        ("range(0, 10, 4)", "[0, 4, 8]"),
        ("range(-3, 0)", "[-3, -2, -1]"),
        (
            "range(-9223372036854775807 - 1, 9223372036854775807, 9223372036854775807)",
            "[-9223372036854775808, -1, 9223372036854775806]",
        ),
        ("reversed([1, 2, 3])", "[3, 2, 1]"),
        ("reversed('ab')", "['b', 'a']"),
        ("enumerate(['a', 'b'])", "[[0, 'a'], [1, 'b']]"),
        ("enumerate('ab', 1)", "[[1, 'a'], [2, 'b']]"),
        ("enumerate({'k': 1}, start=5)", "[[5, 'k']]"),
        ("zip([1, 2, 3], 'ab')", "[[1, 'a'], [2, 'b']]"),
        ("zip([1, 2], [3, 4], [5, 6])", "[[1, 3, 5], [2, 4, 6]]"),
        ("zip()", "[]"),
        ("zip([1, 2])", "[[1], [2]]"),
        ("zip({'a': 1}, [9])", "[['a', 9]]"),
        ("any([0, '', 1])", "True"),
        ("any([])", "False"),
        ("any([0, None, []])", "False"),
        ("all([1, 'a'])", "True"),
        ("all([1, 0])", "False"),
        ("all([])", "True"),
        ("isinstance(1, int)", "True"),
        ("isinstance(1.0, float)", "True"),
        ("isinstance(1, float)", "False"),
        ("isinstance(None, None)", "True"),
        ("isinstance(0, None)", "False"),
        ("isinstance('a', [int, str])", "True"),
        ("isinstance([], [int, str])", "False"),
        ("isinstance({}, dict)", "True"),
        ("isinstance([], list)", "True"),
        ("isinstance(True, bool)", "True"),
        ("isinstance(1, bool)", "False"),
        ("isinstance(None, [int, None])", "True"),
        ("isinstance(1, [])", "False"),
    ]);
    exprs_raise(&["min([])", "max([])", "range(1, 2, 0)"], ExcKind::ValueError, "E_VALUE");
    exprs_raise(
        &[
            "len(5)",
            "len(None)",
            "abs('a')",
            "abs(None)",
            "max(1, 'a')",
            "min(5)",
            "min('abc')",
            "min(None, None)",
            "sum([1, 'a'])",
            "sum('ab')",
            "sum([1], 'a')",
            "sum([[1]])",
            "range(1.5)",
            "range('a')",
            "range(1, None)",
            "reversed({'a': 1})",
            "reversed(5)",
            "any(1)",
            "all('ab')",
            "isinstance(1, 5)",
            "isinstance(1, [int, 5])",
            "isinstance(1, 'int')",
            "isinstance(1, ValueError)",
            "enumerate([1], 'a')",
            "enumerate(5)",
            "zip([1], 5)",
        ],
        ExcKind::TypeError,
        "E_TYPE",
    );
    exprs_raise(
        &[
            "min()",
            "len()",
            "len(1, 2)",
            "range()",
            "range(1, 2, 3, 4)",
            "isinstance(1)",
            "isinstance(1, int, 2)",
            "max(1, 2, key=1)",
            "abs()",
            "sum()",
            "zip([1], strict=True)",
            "any()",
            "repr()",
            "reversed()",
        ],
        ExcKind::TypeError,
        "E_ARG_BINDING",
    );
    exprs_raise(
        &["sum([9223372036854775807, 1])", "enumerate('abc', 9223372036854775806)"],
        ExcKind::OverflowError,
        "E_INT_OVERFLOW",
    );
}

#[test]
fn round_matches_python() {
    check_exprs(&[
        ("round(2.5)", "2"),
        ("round(3.5)", "4"),
        ("round(-0.5)", "0"),
        ("round(0.5)", "0"),
        ("round(1.5)", "2"),
        ("round(-1.5)", "-2"),
        ("round(-2.5)", "-2"),
        ("round(2.4999)", "2"),
        ("round(2.5001)", "3"),
        ("round(1e15 + 0.5)", "1000000000000000"),
        ("round(3)", "3"),
        ("round(2.5, None)", "2"),
        ("round(2.675, 2)", "2.67"),
        ("round(-2.675, 2)", "-2.67"),
        ("round(0.125, 2)", "0.12"),
        ("round(0.375, 2)", "0.38"),
        ("round(1.0, 2)", "1.0"),
        ("round(2.5, 0)", "2.0"),
        ("round(3.5, 0)", "4.0"),
        ("round(123.456, 1)", "123.5"),
        ("round(123.456, 2)", "123.46"),
        ("round(0.1 + 0.2, 10)", "0.3"),
        ("round(1.005, 2)", "1.0"),
        ("round(1234.5678, -2)", "1200.0"),
        ("round(1250.0, -2)", "1200.0"),
        ("round(1350.0, -2)", "1400.0"),
        ("round(5.0, -1)", "0.0"),
        ("round(15.0, -1)", "20.0"),
        ("round(1e20, 2)", "1e+20"),
        ("round(1e-5, 3)", "0.0"),
        ("round(-1e-5, 3)", "-0.0"),
        ("round(1.5, 9223372036854775807)", "1.5"),
        ("round(1.5, -9223372036854775807 - 1)", "0.0"),
        ("round(float('inf'), 2)", "inf"),
        ("round(float('nan'), 2)", "nan"),
        ("round(1234, -2)", "1200"),
        ("round(1250, -2)", "1200"),
        ("round(1350, -2)", "1400"),
        ("round(-1250, -2)", "-1200"),
        ("round(-1251, -2)", "-1300"),
        ("round(15, -1)", "20"),
        ("round(25, -1)", "20"),
        ("round(5, 1)", "5"),
        ("round(5, -9223372036854775807 - 1)", "0"),
        ("round(4000000000000000000, -19)", "0"),
        ("round(1.23456789, ndigits=4)", "1.2346"),
        ("isinstance(round(2.5), int)", "True"),
        ("isinstance(round(2.5, 1), float)", "True"),
    ]);
    exprs_raise(&["round('a')", "round(None)", "round(1.5, 1.0)", "round(1.5, 'a')"], ExcKind::TypeError, "E_TYPE");
    exprs_raise(&["round(float('nan'))"], ExcKind::ValueError, "E_VALUE");
    exprs_raise(
        &[
            "round(float('inf'))",
            "round(1e19)",
            "round(9223372036854775807, -1)",
            "round(9000000000000000000, -19)",
            "round(1.7976931348623157e308, -308)",
        ],
        ExcKind::OverflowError,
        "E_INT_OVERFLOW",
    );
}
