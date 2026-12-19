# Carat v0.1 形式文法（EBNF）

- 状態: v0.1 開発版。言語の仕様は正式に確定する前で、今後変わることがある。構文解析の実装（`crates/carat-core`）はこの文法に沿っている。
- 設計時の文法の説明と [PYTHON_DIFFERENCES.md](PYTHON_DIFFERENCES.md) を具体化したもの。具体化にあたって本書で決めた箇所は、末尾「§9 本書で補完した判断」に一覧する。
- 記法: `x?` 省略可、`x*` 0回以上、`x+` 1回以上、`a | b` 選択、`'...'` 終端記号、大文字は字句トークン。

## 1. ソースと字句

### 1.1 ソースファイル

- 符号化はUTF-8。先頭のBOM（U+FEFF）1個は無視する。不正なUTF-8は`E_SYNTAX`。
- 改行はLFまたはCRLF（混在可）。単独CRは`E_SYNTAX`。最終行の改行は省略可。
- NUL文字、および文字列・コメントの外にある制御文字（タブ・改行以外）は`E_SYNTAX`。

### 1.2 行構造とインデント

```ebnf
file        = ( NEWLINE | statement )* ENDMARKER ;
```

- 論理行の終わりで`NEWLINE`、ブロックの開始と終了で`INDENT` / `DEDENT`を生成する（Pythonと同じスタック方式）。
- インデントに使えるのは**半角スペース（U+0020）のみ**。タブは`E_INDENT_TAB`、全角空白（U+3000）は`E_INDENT_FULLWIDTH`、それ以外の空白類は`E_INDENT`。
- インデント幅は任意（同一ブロック内で一致していればよい）。どの外側レベルとも一致しない字下げ戻しは`E_INDENT`。
- 空行とコメントだけの行は`NEWLINE`を生成しない。
- `(` `[` `{` の内側では改行を無視する（暗黙の行継続）。行末の`\`による継続は`E_UNSUPPORTED_SYNTAX`（括弧で囲むよう案内）。
- 1行に複数の文を`;`で並べることはできない（`E_UNSUPPORTED_SYNTAX`）。

### 1.3 コメント

`#`から行末まで。文字列リテラル内の`#`はコメントではない。

### 1.4 識別子とキーワード

```ebnf
NAME        = id_start id_continue* ;      (* キーワードを除く *)
id_start    = '_' | <Unicode XID_Start> ;
id_continue = id_start | <Unicode XID_Continue> ;
```

- 日本語など非ASCIIの識別子を使える。ソース上の表記はNFKC正規化して比較し、**表記が異なるのに正規化後に一致する識別子が同じモジュールにあれば`E_IDENT_NFKC_COLLISION`**（例: `ｘ`と`x`）。
- キーワード（識別子に使えない）:

```text
False  None  True  and  as  assert  break  continue  def  del  elif  else  except
finally  for  from  global  if  import  in  is  not  or  pass  raise  return  try  while
```

- 予約済み非対応語（識別子に使えず、使用箇所は`E_UNSUPPORTED_SYNTAX`で代替を案内）:

```text
class  lambda  with  async  await  yield  nonlocal  match  case
```

- 予約名前空間 `FILE DIR UI RUNTIME AI SKILL WINDOW` は`NAMESPACE '.' NAME '(' ... ')'`の形でだけ書ける。代入・別名・引数渡し・import・値としての参照は`E_RESERVED_NAMESPACE`。
- 利用不可の名前（`eval` `exec` `open` `input` など、一覧は`api/stdlib.json`の`not_available`）は呼び出しも定義も`E_FORBIDDEN_NAME`。
- 型名 `int float str bool list dict`、例外型名、組込み関数名、標準モジュール名は再定義できない（`E_FORBIDDEN_NAME`）。

### 1.5 数値リテラル

```ebnf
INT         = dec_int | hex_int ;
dec_int     = '0' ( '_'? '0' )* | nonzero ( '_'? digit )* ;
hex_int     = '0' ( 'x' | 'X' ) ( '_'? hexdigit )+ ;
FLOAT       = ( digitpart '.' digitpart? | '.' digitpart ) exponent? | digitpart exponent ;
digitpart   = digit ( '_'? digit )* ;
exponent    = ( 'e' | 'E' ) ( '+' | '-' )? digitpart ;
```

- 8進（`0o17`）、2進（`0b101`）、複素数（`1j`）、先頭ゼロ付き10進（`012`）は`E_UNSUPPORTED_LITERAL`。
- 整数リテラルが符号付き64bitに収まらない場合は`E_CONST_OVERFLOW`（`-9223372036854775808`は単項マイナスとの組で許可）。

### 1.6 文字列リテラル

```ebnf
STRING      = prefix? ( short_str | long_str ) ;
prefix      = 'r' | 'R' | 'f' | 'F' | 'rf' | 'fr' | 'Rf' | 'rF' | ... ;   (* r と f の組合せのみ *)
short_str   = "'" item* "'" | '"' item* '"' ;         (* 改行を含まない *)
long_str    = "'''" item* "'''" | '"""' item* '"""' ; (* 改行を含んでよい *)
```

- エスケープ: `\\` `\'` `\"` `\n` `\r` `\t` `\0` `\xhh` `\uXXXX` `\UXXXXXXXX`、および行末の`\`（long_str内の改行抑止）。それ以外の`\`＋文字は`E_SYNTAX`（Pythonは警告のみで通すが、Caratは明示エラー）。サロゲート単独のコードポイントは`E_SYNTAX`。
- `r`接頭辞はエスケープを解釈しない。
- 接頭辞 `b` `u` とその組合せは`E_UNSUPPORTED_LITERAL`。
- 隣接する文字列リテラルは連結する（`"a" "b"` → `"ab"`）。
- 全角の引用符（`“` `”` `‘` `’` `＂` `＇`）が文字列の外にあれば`E_FULLWIDTH_SYMBOL`。

### 1.7 f-string

```ebnf
f_item      = literal_char | '{{' | '}}' | '{' expression ( ':' format_spec )? '}' ;
format_spec = ( fill? align )? sign? '0'? width? ','? ( '.' precision )? type? ;
align       = '<' | '>' | '^' ;
sign        = '+' | '-' ;
type        = 'd' | 'f' | 'e' | '%' | 's' | 'x' ;
```

- 埋込み式は通常の`expression`。式の中に、外側と同じ種類の引用符・バックスラッシュ・`#`・改行（三重引用符でも）は書けない。f-stringの入れ子は不可。
- `!r` `!s` `!a`、`{x=}`、書式指定内の入れ子`{}`、上記以外の型文字は`E_UNSUPPORTED_LITERAL`。
- 書式の意味はPythonと同じ（`:.2f` `:>8` `:,` `:05d` `:.1%`）。

### 1.8 演算子と区切り

```text
+  -  *  /  //  %  **  ==  !=  <  <=  >  >=  =  +=  -=  *=  /=  //=  %=  **=
(  )  [  ]  {  }  ,  :  .  ->  |
```

- `|` は型注釈の中だけで使える。
- `&` `^` `~` `<<` `>>` `@` `:=` `...` `;` とその複合代入、`<>` は`E_UNSUPPORTED_SYNTAX`。
- 全角の記号（`（` `）` `：` `，` `＝` `＋` など）は`E_FULLWIDTH_SYMBOL`で、対応するASCII記号を案内する。

## 2. 文

```ebnf
statement     = simple_stmt | compound_stmt ;
simple_stmt   = small_stmt NEWLINE ;
small_stmt    = assign_stmt | augassign_stmt | annassign_stmt | expr_stmt
              | return_stmt | raise_stmt | assert_stmt | del_stmt
              | 'pass' | 'break' | 'continue'
              | import_stmt | from_stmt | global_stmt ;
compound_stmt = if_stmt | while_stmt | for_stmt | try_stmt | funcdef ;
block         = NEWLINE INDENT statement+ DEDENT ;
```

- ブロックは必ず改行して字下げする。`if x: pass`のような同一行の本体は`E_UNSUPPORTED_SYNTAX`。

### 2.1 代入

```ebnf
assign_stmt    = ( target_list '=' )+ assign_value ;
assign_value   = expression | expression ( ',' expression )+ ;
target_list    = target | target ( ',' target )+ ','? | '[' target ( ',' target )* ','? ']' ;
target         = NAME | primary '[' expression ']' ;
augassign_stmt = target augop expression ;
augop          = '+=' | '-=' | '*=' | '/=' | '//=' | '%=' | '**=' ;
annassign_stmt = NAME ':' type ( '=' expression )? ;
del_stmt       = 'del' primary '[' expression ']' ;
```

- `a = b = 0`の連鎖代入は右辺を1回評価し、左から順に代入する。
- **アンパック**: 左辺が複数ターゲットのとき、右辺はlist（要素数一致、不一致は`ValueError`）。`a, b = b, a`のように右辺にカンマ区切りの式を書けるのは**代入文の右辺だけ**の特例で、その場でlistを作るのと同じ意味。ターゲットの入れ子（`a, [b, c] = ...`）と`*rest`は不可。
- 右辺のカンマ並びを単独ターゲットに代入する`t = 1, 2`は`E_UNSUPPORTED_SYNTAX`（tupleなし。`[1, 2]`を案内）。
- 属性への代入（`x.y = 1`）とスライスへの代入（`a[1:2] = ...`）は`E_UNSUPPORTED_SYNTAX`。
- 複合代入のターゲットは1つ。`x += 1`は`x = x + 1`と同じ（listの`+=`は新しいlistを束縛する点がPythonのin-place拡張と異なるため、§9-12で確認事項としている）。
- 値なしの注釈`x: int`は型の宣言のみで、束縛しない。
- `del`は添字要素の削除（`del d["k"]`、`del items[0]`）だけ。変数の削除`del x`とスライス削除は`E_UNSUPPORTED_SYNTAX`。

### 2.2 式文

```ebnf
expr_stmt = expression ;
```

呼び出し以外の式文（`x + 1`だけの行など）は許可するが値は捨てる。文字列リテラル単独の行（docstring）は許可する。

### 2.3 制御

```ebnf
if_stmt     = 'if' expression ':' block ( 'elif' expression ':' block )* ( 'else' ':' block )? ;
while_stmt  = 'while' expression ':' block ;
for_stmt    = 'for' target_list 'in' expression ':' block ;
return_stmt = 'return' expression? ;
assert_stmt = 'assert' expression ( ',' expression )? ;
```

- `for`/`while`の`else`節は`E_UNSUPPORTED_SYNTAX`。
- `for`の反復元はlist、str（コードポイント単位）、dict（キー、挿入順）。反復中に同じlist/dictの要素数を変えると`ValueError`（`E_MUTATED_DURING_ITERATION`）。
- `for`の反復元に**直接**書いた`range(...)` `enumerate(...)` `zip(...)`はlistを作らず逐次に回す（結果は同じ）。
- `return a, b`は`E_UNSUPPORTED_SYNTAX`（`return [a, b]`を案内）。`return`は関数内のみ、`break`/`continue`はループ内のみ。

### 2.4 例外

```ebnf
try_stmt      = 'try' ':' block
                ( except_clause+ ( 'else' ':' block )? ( 'finally' ':' block )?
                | 'finally' ':' block ) ;
except_clause = 'except' exc_spec ( 'as' NAME )? ':' block ;
exc_spec      = EXC_NAME | '(' EXC_NAME ( ',' EXC_NAME )* ','? ')' ;
raise_stmt    = 'raise' ( expression )? ;
```

- `EXC_NAME`は`api/errors.json`の`exceptions`にある型名。未知の名前は`E_NAME_UNDEFINED`。
- 型なしの`except:`は`E_UNSUPPORTED_SYNTAX`（`except Exception:`を案内）。
- `except (A, B) as e:`の括弧は複数型指定のための専用構文で、tuple値ではない。
- `raise`の式は例外値に評価されるもの: `ValueError("msg")`、`ValueError`（引数なしと同じ）、捕捉済みの変数`e`。引数なしの`raise`は`except`ブロック内での再送出。`raise X from Y`は`E_UNSUPPORTED_SYNTAX`。
- 例外型の呼び出しは引数0個または1個（str）。例外値は変数に保持し、`e.code` `e.message`と型別の読み取り専用属性を参照できる。list/dictへ格納する、関数へ渡す、`==`で比較することは不可（`TypeError`）。`str(e)`と`print(e)`はメッセージを返す。
- `as NAME`で束縛した変数は`except`ブロックを抜けると未束縛になる（Pythonと同じ）。
- 捕捉不能な停止（`api/errors.json`の`uncatchable`）はどの`except`にも一致しない。

### 2.5 関数

```ebnf
funcdef    = 'def' NAME '(' params? ')' ( '->' type )? ':' block ;
params     = param ( ',' param )* ','? ;
param      = NAME ( ':' type )? ( '=' default )? ;
default    = ( '-' )? ( INT | FLOAT ) | STRING | 'True' | 'False' | 'None' ;
```

- `def`は**モジュールのトップレベルだけ**（関数内・`if`内・ループ内の定義は`E_UNSUPPORTED_SYNTAX`）。同名関数の再定義は`E_SYNTAX`。
- 既定値は不変リテラルのみ。既定値を持つ引数の後ろに既定値なしの引数は置けない。
- `*args` `**kwargs` `*` `/`、デコレータ（`@`）は`E_UNSUPPORTED_SYNTAX`。
- 呼び出しは位置引数→名前付き引数の順。同じ引数の二重指定・不足・過剰は静的に検出できれば`E_ARG_BINDING`、できなければ実行時`TypeError`。
- 関数は値ではない。関数名を呼び出し以外で参照すると`E_FUNCTION_VALUE`。呼び出し可能な定義はモジュール全体から前方参照できる。
- 末尾まで`return`なしで終わると`None`を返す。再帰は可（深さ上限あり）。

### 2.6 モジュール

```ebnf
import_stmt = 'import' module_as ( ',' module_as )* ;
module_as   = NAME ( 'as' NAME )? ;
from_stmt   = 'from' NAME 'import' ( import_as ( ',' import_as )* ','?
                                   | '(' import_as ( ',' import_as )* ','? ')' ) ;
import_as   = NAME ( 'as' NAME )? ;
global_stmt = 'global' NAME ( ',' NAME )* ;
```

- `import`/`from`は**モジュールのトップレベルだけ**。モジュール名は単一の識別子（ドット付き`a.b`、相対`from . import`、`from m import *`は`E_UNSUPPORTED_SYNTAX`）。
- 解決順: 純粋標準モジュール（`math json time path re csv`）→ エントリと同じディレクトリの`<name>.carat` → manifestの`[[packages]]`。標準モジュールと同名のローカルファイルは`E_IMPORT_FORBIDDEN`（すり替え防止）。
- Python標準・外部モジュール名（`os sys subprocess typing ...`）は`E_IMPORT_FORBIDDEN`で、代替があれば案内する（`typing`は「型注釈は組込み。importは不要」）。
- `from m import name`で取り込めるのは関数と、モジュールトップレベルの変数（取り込み時点の値の束縛）。`import m`では`m.func(...)`と`m.NAME`の読み取りができ、`m.NAME = ...`はできない。
- 循環importは`E_IMPORT_CYCLE`。モジュールのトップレベルは最初のimport時に1回だけ実行する。`__name__`はエントリで`"__main__"`、それ以外でモジュール名。
- `global`は関数内でのみ使い、モジュール変数への代入を許可する。宣言なしで関数内から代入した名前はローカル。**同名のモジュール変数があるのに宣言なしで代入すると`E_GLOBAL_REQUIRED`**（Pythonは黙ってローカルを作る。取り違え防止のための明示エラー）。

## 3. 式

```ebnf
expression   = or_test ( 'if' or_test 'else' expression )? ;
or_test      = and_test ( 'or' and_test )* ;
and_test     = not_test ( 'and' not_test )* ;
not_test     = 'not' not_test | comparison ;
comparison   = arith ( comp_op arith )* ;
comp_op      = '==' | '!=' | '<' | '<=' | '>' | '>=' | 'in' | 'not' 'in' | 'is' | 'is' 'not' ;
arith        = term ( ( '+' | '-' ) term )* ;
term         = factor ( ( '*' | '/' | '//' | '%' ) factor )* ;
factor       = ( '+' | '-' ) factor | power ;
power        = primary ( '**' factor )? ;
primary      = atom trailer* ;
trailer      = '(' arguments? ')' | '[' subscript ']' | '.' NAME ;
arguments    = argument ( ',' argument )* ','? ;
argument     = expression | NAME '=' expression ;
subscript    = expression | expression? ':' expression? ( ':' expression? )? ;
atom         = NAME | INT | FLOAT | STRING+ | 'True' | 'False' | 'None'
             | '(' expression ')' | list_display | list_comp | dict_display ;
list_display = '[' ( expression ( ',' expression )* ','? )? ']' ;
list_comp    = '[' expression 'for' target_list 'in' or_test ( 'if' or_test )? ']' ;
dict_display = '{' ( key_value ( ',' key_value )* ','? )? '}' ;
key_value    = expression ':' expression ;
```

### 3.1 優先順位（弱い→強い）と結合

| 順 | 演算 | 結合 |
|---|---|---|
| 1 | `a if c else b` | 右 |
| 2 | `or` | 左 |
| 3 | `and` | 左 |
| 4 | `not x` | 前置 |
| 5 | `in` `not in` `is` `is not` `==` `!=` `<` `<=` `>` `>=` | 連鎖 |
| 6 | `+` `-` | 左 |
| 7 | `*` `/` `//` `%` | 左 |
| 8 | 単項 `+x` `-x` | 前置 |
| 9 | `**` | 右（`-2 ** 2`は`-(2 ** 2)`、`2 ** -1`は`2 ** (-1)`） |
| 10 | 呼び出し・添字・スライス・属性 | 左 |

### 3.2 構文上の制限

- `(a, b)` と `()`、内包表記のない`(x for ...)`は`E_UNSUPPORTED_SYNTAX`（tuple・ジェネレータなし）。`(expr)`は単なる括弧。
- `{a, b}`（集合）、`{k: v for ...}`（辞書内包）、`{*a}` `[*a]` `{**d}` `f(*a)` `f(**d)`は`E_UNSUPPORTED_SYNTAX`。
- 内包表記は`for`1つ・`if`1つまで。2つ目の`for`や`if`は`E_UNSUPPORTED_SYNTAX`。内包表記の変数は外へ漏れない。
- `is` / `is not`の右辺は`None`のみ。それ以外は`E_UNSUPPORTED_SYNTAX`（`==`を案内）。
- 連鎖比較`a < b < c`は`b`を1回だけ評価し、`a < b and b < c`と同じ（短絡する）。
- 呼び出しの対象は次のどれか: 組込み関数名、同一モジュールの関数名、`from`で取り込んだ関数名、`module.function`、値に対するメソッド`expr.method`、`NAMESPACE.NAME`、例外型名。それ以外（`f()()`、`items[0]()`など）は`E_FUNCTION_VALUE`。
- 呼び出しを伴わない属性参照は、モジュールの定数・変数（`math.pi`）と例外値の属性（`e.code`）だけ。
- 辞書リテラルと添字のキーはstr。静的にstr以外と分かれば`E_TYPE_MISMATCH`、実行時は`TypeError`。

### 3.3 評価規則（要点。数値の細部は適合テストで固定）

- 評価順は左から右。引数は書かれた順に評価する。
- **真偽**: `None` `False` `0` `0.0` `""` `[]` `{}` が偽、それ以外は真。`and` / `or`は短絡し、最後に評価した**値**を返す。`not`は常にbool。
- **数値**: int（符号付き64bit）とfloat（binary64）。intとfloatの混在はfloatへ変換。`/`は常にfloat。`//`と`%`は床方向（`-7 // 2 == -4`、`-7 % 2 == 1`、`7 % -2 == -1`、floatも同様）。ゼロ除算は`ZeroDivisionError`。int演算の結果が範囲外なら`OverflowError`。
- `**`: int同士で指数が負ならfloat（`2 ** -1 == 0.5`）、`0 ** -1`は`ZeroDivisionError`、範囲外は`OverflowError`。負数の非整数乗（Pythonでは複素数）は`ValueError`。
- **boolは数値ではない**: `True + 1`、`-True`、`True < 2`は`TypeError`。`True == 1`は`False`。`int(True)`は1。
- **`+` `*`**: `str + str`、`list + list`、`str * int`、`list * int`（結果サイズを先に検査）。`str + int`などは`TypeError`。
- **等価**: `==`は型が違えば`False`（intとfloatだけは数値として比較）。list・dictは要素ごと（循環は深さ制限付きで安全に処理）。**順序比較**は数値同士、str同士（コードポイント順）、list同士（辞書式）だけで、それ以外は`TypeError`。
- **`in`**: `str in str`は部分文字列、`x in list`は等価な要素の有無、`key in dict`はキーの有無（str以外のキーは`False`）。
- **添字**: list/strは整数（負は末尾から）。範囲外は`IndexError`。dictは`KeyError`。strの添字とスライスはコードポイント単位。スライスは範囲外を切り詰め、`step`が0なら`ValueError`。
- 型注釈は実行時に値を変換しない。

## 4. 型注釈

```ebnf
type      = type_atom ( '|' type_atom )* ;
type_atom = 'int' | 'float' | 'str' | 'bool' | 'None'
          | 'list' ( '[' type ']' )?
          | 'dict' ( '[' 'str' ',' type ']' )? ;
```

- 書ける場所は変数の注釈、引数、戻り値。未知の型名、`Optional[...]` `Union[...]` `Any` `tuple[...]`、文字列での前方参照は`E_UNSUPPORTED_SYNTAX`（`int | None`などを案内）。
- 静的検査は、注釈・リテラル・組込みやAPIの戻り型から**明白に**矛盾するものだけを`E_TYPE_MISMATCH`にする。`float`注釈へのintは可（数値の暗黙変換）。推論できない箇所は警告`W_TYPE_UNKNOWN`に留めて実行時の動的検査に任せる。

## 5. スコープ

- モジュールのトップレベルがモジュールスコープ、関数本体がローカルスコープ。`if` `for` `while` `try`は新しいスコープを作らない。内包表記の反復変数だけは式の内側に閉じる。
- 名前の解決はローカル→モジュール→組込み。関数内からモジュール変数を**読む**のは宣言不要、**代入**は`global`が必要。
- どの経路でも束縛されない名前の参照は`E_NAME_UNDEFINED`（静的）。束縛前に読まれる可能性が残る場合は実行時`NameError`。

## 6. 静的に検査する事項（`carat check`と`carat run`の実行前）

1. 字句・構文、非対応構文（代替例付き）。
2. import解決、循環、禁止モジュール。
3. 名前解決、関数の値化、予約名前空間の誤用、利用不可の名前。
4. `NAMESPACE.NAME`がカタログにあること、位置引数の個数・未知のキーワード・必須の不足、リテラル引数の型と列挙値。
5. 使用APIのcapabilityがmanifestの`capabilities.requested`にあること（`E_CAPABILITY_UNDECLARED`）、`AI.USE`の候補と`SKILL.RUN`のリテラルSkill名が`[skills].allow`にあること、`kb`と`WINDOW`の`target`リテラルが宣言済みであること。
6. 明白な型不一致、定数式のint範囲超過。

静的検査の合格は実行権限の付与ではない。実行時は副作用のたびにRuntimeが権限を再検査する。

## 7. 非対応構文と案内（`E_UNSUPPORTED_SYNTAX`の代表）

| 書いたもの | 案内 |
|---|---|
| `class` | dictと関数で表す |
| `lambda`、関数を引数に渡す | `def`で定義して名前で直接呼ぶ。並べ替えは`sorted(items, by="key")` |
| `with open(...)` | `FILE.READ` / `FILE.WRITE` |
| `(a, b)`、`return a, b` | `[a, b]` |
| `{a, b}`（集合） | list、または`dict`のキー |
| `{k: v for ...}` | `for`ループでdictへ代入 |
| `for ... else` / `while ... else` | フラグ変数 |
| `except:` | `except Exception:` |
| `x is y`（`None`以外） | `x == y` |
| `*args` / `**kwargs` | 既定値付き引数、またはlist/dict引数 |
| 関数内の`def`、デコレータ | トップレベルの`def` |
| `async` / `await` / `yield` | 逐次処理、並列推論は`AI.PARALLEL` |
| `a := b` | 代入文を分ける |
| `del x` | 不要（スコープを抜ければ消える） |
| 行末`\`継続 | 括弧で囲む |
| `0o17` / `0b101` / `1j` / `b"..."` | 10進・16進、str |
| `from typing import ...` | 不要。`int | None`、`list[str]`をそのまま書く |
| `import os`など | 大文字名前空間API（`FILE` `DIR` `RUNTIME`）とCarat標準モジュール |

## 8. 適合テストとの対応

設計時の文法説明の代表例、本書§1〜§5の各規則、§7の各行について、「受理して期待出力」「拒否して期待コード」の組からなる適合テストで確かめている（適合テスト一式は開発側にあり、このリポジトリには含めていない）。CPythonを期待値の計算に使うのは純粋言語部分に限り、Carat本体には含めない。

## 9. 本書で補完した判断

| # | 判断 | 根拠・代替 |
|---|---|---|
| 1 | 未知のエスケープ`\q`は明示エラー | Pythonは警告のみ。誤記の黙認を避ける |
| 2 | 隣接文字列リテラルの連結を許可 | 長い文面を括弧内で折り返すため。Pythonと同じ結果 |
| 3 | `;`での複数文、`if x: pass`の同一行本体は非対応 | 可読性と診断位置の単純化。Pythonで有効なため明示エラー |
| 4 | 型なし`except:`は非対応、`except (A, B)`は専用構文として許可 | 捕捉範囲の明示 |
| 5 | `del`は添字要素のみ | 設計時の文法説明が禁止するのは`del variable`。dict/listの要素削除は実用上必要 |
| 6 | `def`と`import`はトップレベルのみ | 関数が値でないため入れ子定義の意味がない。静的解析を完全にする |
| 7 | 宣言なしのモジュール変数への代入は`E_GLOBAL_REQUIRED` | 設計時の文法説明「代入はglobal宣言が必要」をエラーとして具体化 |
| 8 | `for`/`while`の`else`は非対応 | 利用頻度が低く誤読が多い |
| 9 | 内包表記のアンパック`[k for k, v in d.items()]`を許可 | `dict.items()`の利用に必要 |
| 10 | 反復中の要素数変更は`ValueError` | Pythonはdictのみエラーでlistは未定義的挙動。安全側で統一 |
| 11 | 型注釈に`Any`を置かない（注釈なし＝動的） | `typing`を持ち込まない |
| 12 | `x += [..]`は新しいlistの束縛（`x = x + [..]`） | **要確認**: Pythonはin-place拡張で別名にも反映される。Python互換（in-place）にする案もある |
| 13 | 例外値はlist/dictに入れられない | 例外は7基本型の外の内部値（言語仕様§2） |
| 14 | 標準モジュールと同名のローカルモジュールは拒否 | すり替えによる誤動作防止 |
| 15 | `key in dict`でstr以外のキーは`False` | Pythonと同じ結果（エラーにしない） |
