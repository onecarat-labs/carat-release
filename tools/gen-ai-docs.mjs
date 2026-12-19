// Generates the AI-facing reference pages from the contract files, so that the pages
// cannot drift from api/catalog.json, api/stdlib.json and api/errors.json.
//
//   node tools/gen-ai-docs.mjs            writes docs/API_REFERENCE.md and docs/STDLIB_REFERENCE.md
//   node tools/gen-ai-docs.mjs --check    exits 1 if the files on disk differ from what would be written
//
// Development tool only (Node.js). Not part of the product and not shipped in a distribution.
import { readFileSync, writeFileSync, existsSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const read = (p) => JSON.parse(readFileSync(join(root, p), "utf8"));
const catalog = read("api/catalog.json");
const stdlib = read("api/stdlib.json");
const errors = read("api/errors.json");

const defs = catalog.$defs;
const resolve = (s) => {
  if (s && typeof s === "object" && typeof s.$ref === "string") {
    const name = s.$ref.replace("#/$defs/", "");
    const { $ref, ...rest } = s;
    return { ...defs[name], ...rest, __def: name };
  }
  return s ?? {};
};
const tname = { string: "str", integer: "int", number: "float", boolean: "bool", array: "list", object: "dict", null: "None" };
const lit = (v) => {
  if (v === null) return "None";
  if (v === true) return "True";
  if (v === false) return "False";
  if (typeof v === "string") return JSON.stringify(v);
  if (Array.isArray(v)) return "[" + v.map(lit).join(", ") + "]";
  if (typeof v === "object") return "{" + Object.entries(v).map(([k, x]) => `${JSON.stringify(k)}: ${lit(x)}`).join(", ") + "}";
  return String(v);
};
const typeOf = (schema) => {
  const s = resolve(schema);
  let t;
  if (s.enum) t = s.enum.map(lit).join(" \\| ");
  else if (s.const !== undefined) t = lit(s.const);
  else if (Array.isArray(s.type)) t = s.type.map((x) => tname[x] ?? x).join(" \\| ");
  else if (s.type === "array") {
    const it = s.items ? typeOf(s.items) : "any";
    t = `list[${it}]`;
  } else if (s.type) t = tname[s.type] ?? s.type;
  else if (s.oneOf) t = s.oneOf.map(typeOf).join(" \\| ");
  else t = "any";
  return t;
};
const constraints = (schema) => {
  const s = resolve(schema);
  const c = [];
  for (const k of ["minimum", "maximum", "exclusiveMinimum", "exclusiveMaximum", "minLength", "maxLength", "minItems", "maxItems", "pattern"]) {
    if (s[k] !== undefined) c.push(`${k} ${k === "pattern" ? "`" + s[k] + "`" : s[k]}`);
  }
  if (s.uniqueItems) c.push("uniqueItems");
  if (s.__def) c.push(`共通の型 \`${s.__def}\``);
  return c.join(", ");
};
const cell = (t) => String(t ?? "").replace(/\|/g, "\\|").replace(/\r?\n/g, " ");

const signature = (api) => {
  const props = api.request_schema.properties ?? {};
  const req = new Set(api.request_schema.required ?? []);
  const pos = api.positional ?? [];
  const parts = [];
  const show = (name) => {
    const p = props[name] ?? {};
    if (p.default !== undefined) return `${name}=${lit(p.default)}`;
    return req.has(name) ? name : `${name}=…`;
  };
  for (const name of pos) parts.push(show(name));
  const kw = Object.keys(props).filter((n) => !pos.includes(n));
  if (kw.length) {
    parts.push("*");
    for (const name of kw) parts.push(req.has(name) ? `${name}=<必須>` : show(name));
  }
  return `${api.id}(${parts.join(", ")}) -> ${api.return_type}`;
};

const describeObject = (schema, depth = 0) => {
  const s = resolve(schema);
  const out = [];
  const pad = "  ".repeat(depth);
  if (s.type === "object" || (Array.isArray(s.type) && s.type.includes("object"))) {
    for (const [k, v] of Object.entries(s.properties ?? {})) {
      const r = resolve(v);
      const d = [r.description, constraints(v)].filter(Boolean).join(" / ");
      out.push(`${pad}- \`${k}\`: ${typeOf(v).replace(/\\\|/g, "|")}${d ? " — " + d : ""}`);
      if (depth < 2) out.push(...describeObject(r.type === "array" ? r.items : r, depth + 1));
    }
  } else if (s.type === "array" && s.items) {
    out.push(...describeObject(s.items, depth));
  }
  return out;
};

// ---------------------------------------------------------------- API reference
const A = [];
A.push("# Carat v0.1 API リファレンス（自動生成）");
A.push("");
A.push("このファイルは `api/catalog.json` から `tools/gen-ai-docs.mjs` が生成する。**手で編集しない。** 契約の正本は `api/catalog.json`。");
A.push("書き方の規則と例は [`CARAT_FOR_AI.md`](CARAT_FOR_AI.md)、組込み関数・純粋モジュール・例外は [`STDLIB_REFERENCE.md`](STDLIB_REFERENCE.md)。");
A.push("");
A.push(`API は ${catalog.api.length} 個。名前空間は ${catalog.reserved_namespaces.map((n) => "`" + n + "`").join(" ")}（予約済み。import・別名・代入・値としての受け渡しはできない）。`);
A.push(`**ここにない API は存在しない。** 先送りで未提供: ${catalog.deferred.map((n) => "`" + n + "`").join(" ")}。`);
A.push("");
A.push("## 共通の約束");
A.push("");
for (const [k, v] of Object.entries(catalog.conventions)) {
  if (k === "common_errors") {
    A.push("- **common_errors**:");
    for (const e of v) A.push(`  - \`${e.type}\`: ${e.when}`);
  } else A.push(`- **${k}**: ${v}`);
}
A.push("");
A.push("## 権限（capability）");
A.push("");
A.push("`carat.toml` の `[capabilities].requested` に書く名前。書いただけでは許可されず、実行時に利用者が承認する。");
A.push("");
A.push("| capability | 意味 |");
A.push("|---|---|");
for (const [k, v] of Object.entries(catalog.capabilities)) A.push(`| \`${k}\` | ${cell(v)} |`);
A.push("");
A.push("## 効果（effect）と承認（approval）");
A.push("");
A.push("| effect | 意味 |");
A.push("|---|---|");
for (const [k, v] of Object.entries(catalog.effects)) A.push(`| \`${k}\` | ${cell(v)} |`);
A.push("");
A.push("| approval | 意味 |");
A.push("|---|---|");
for (const [k, v] of Object.entries(catalog.approval_modes)) A.push(`| \`${k}\` | ${cell(v)} |`);
A.push("");
A.push("## 一覧");
A.push("");
A.push("| API | 概要 | 権限 |");
A.push("|---|---|---|");
for (const api of catalog.api) {
  A.push(`| [\`${api.id}\`](#${api.id.toLowerCase().replace(/\./g, "")}) | ${cell(api.summary_ja)} | ${api.capabilities.length ? api.capabilities.map((c) => "`" + c + "`").join(" ") : "なし"} |`);
}
A.push("");
let ns = "";
for (const api of catalog.api) {
  const n = api.id.split(".")[0];
  if (n !== ns) {
    ns = n;
    A.push(`## ${ns}`);
    A.push("");
  }
  A.push(`### ${api.id}`);
  A.push("");
  A.push(api.summary_ja);
  A.push("");
  A.push("```text");
  A.push(signature(api));
  A.push("```");
  A.push("");
  const props = api.request_schema.properties ?? {};
  const req = new Set(api.request_schema.required ?? []);
  const pos = api.positional ?? [];
  if (Object.keys(props).length) {
    A.push("| 引数 | 渡し方 | 型 | 既定値 | 制約・説明 |");
    A.push("|---|---|---|---|---|");
    for (const [name, p] of Object.entries(props)) {
      const r = resolve(p);
      const how = pos.includes(name) ? `位置${pos.indexOf(name) + 1}（キーワードも可）` : "キーワードのみ";
      const dflt = p.default !== undefined ? "`" + lit(p.default) + "`" : req.has(name) ? "必須" : "省略可";
      A.push(`| \`${name}\` | ${how} | ${typeOf(p)} | ${cell(dflt)} | ${cell([constraints(p), r.description].filter(Boolean).join(" / "))} |`);
    }
    A.push("");
  } else {
    A.push("引数なし。");
    A.push("");
  }
  A.push(`- **戻り値**: \`${api.return_type}\``);
  const shape = describeObject(api.response_schema, 1);
  if (shape.length) A.push(...shape);
  A.push(`- **権限**: ${api.capabilities.length ? api.capabilities.map((c) => "`" + c + "`").join(", ") : "不要"}`);
  for (const c of api.conditional_capabilities ?? []) A.push(`  - 条件つき: \`${c.capability}\` — ${c.when}`);
  A.push(`- **効果 / 承認**: \`${api.effect}\` / \`${api.approval}\``);
  if (api.approval_escalation) A.push(`- **承認の格上げ**: ${api.approval_escalation}`);
  A.push(`- **動作**: ${api.contract}`);
  if (api.errors?.length) {
    A.push("- **この API 固有の例外**（共通の例外は「共通の約束」を参照）:");
    for (const e of api.errors) A.push(`  - \`${e.type}\`: ${e.when}`);
  }
  const extra = Object.keys(api).filter((k) => !["id", "summary_ja", "positional", "request_schema", "return_type", "response_schema", "capabilities", "conditional_capabilities", "effect", "approval", "approval_escalation", "contract", "errors", "smoke"].includes(k));
  for (const k of extra) A.push(`- **${k}**: ${typeof api[k] === "string" ? api[k] : "`" + JSON.stringify(api[k]) + "`"}`);
  A.push("");
}
A.push("## 共通の型（`$defs`）");
A.push("");
A.push("引数表の「共通の型」が指す定義。JSON Schema（2020-12 のサブセット）。");
A.push("");
for (const [k, v] of Object.entries(defs)) {
  A.push(`### ${k}`);
  A.push("");
  A.push("```json");
  A.push(JSON.stringify(v, null, 2));
  A.push("```");
  A.push("");
}

// ---------------------------------------------------------------- stdlib reference
const S = [];
const fsig = (name, f) => {
  const kw = new Set(f.kw_only ?? []);
  const parts = [];
  if (f.variadic) parts.push("*" + f.variadic);
  let star = Boolean(f.variadic);
  for (const p of f.params ?? []) {
    if (kw.has(p[0]) && !star) {
      parts.push("*");
      star = true;
    }
    parts.push(p.length > 2 ? `${p[0]}: ${p[1]} = ${lit(p[2])}` : `${p[0]}: ${p[1]}`);
  }
  return `${name}(${parts.join(", ")}) -> ${f.returns ?? "None"}`;
};
const ftable = (prefix, fns) => {
  S.push("| 呼び出し | 例外 | 補足 |");
  S.push("|---|---|---|");
  for (const [name, f] of Object.entries(fns)) {
    S.push(`| \`${cell(fsig(prefix + name, f))}\` | ${cell((f.raises ?? []).join("; "))} | ${cell(f.notes ?? "")} |`);
  }
  S.push("");
};
S.push("# Carat v0.1 組込み関数・純粋モジュール・例外リファレンス（自動生成）");
S.push("");
S.push("このファイルは `api/stdlib.json` と `api/errors.json` から `tools/gen-ai-docs.mjs` が生成する。**手で編集しない。**");
S.push("I/O の API は [`API_REFERENCE.md`](API_REFERENCE.md)、書き方の規則と例は [`CARAT_FOR_AI.md`](CARAT_FOR_AI.md)。");
S.push("");
S.push("**ここにない関数・メソッド・モジュールは存在しない。**");
S.push("");
S.push("## 約束");
S.push("");
for (const [k, v] of Object.entries(stdlib.conventions)) S.push(`- **${k}**: ${v}`);
S.push("");
S.push("## 組込み関数");
S.push("");
ftable("", stdlib.builtins);
S.push("## 型のメソッド");
S.push("");
for (const [t, ms] of Object.entries(stdlib.methods)) {
  S.push(`### ${t}`);
  S.push("");
  if (Object.values(ms).every((m) => m && typeof m === "object" && ("params" in m || "returns" in m))) ftable(`${t}.`, ms);
  else {
    S.push("```json");
    S.push(JSON.stringify(ms, null, 2));
    S.push("```");
    S.push("");
  }
}
S.push("## 純粋モジュール");
S.push("");
S.push("`import <名前>` で使う。これ以外のモジュール（`os` `sys` `subprocess` `requests` など）は `carat check` が拒否する。");
S.push("");
for (const [m, body] of Object.entries(stdlib.pure_modules)) {
  S.push(`### ${m}`);
  S.push("");
  for (const [k, v] of Object.entries(body)) {
    if (k === "functions") ftable(`${m}.`, v);
    else if (k === "constants") {
      S.push("定数: " + Object.entries(v).map(([n, t]) => `\`${m}.${n}\`（${t}）`).join("、"));
      S.push("");
    } else if (typeof v === "string") {
      S.push(`- **${k}**: ${v}`);
      S.push("");
    } else {
      S.push(`- **${k}**:`);
      S.push("");
      S.push("```json");
      S.push(JSON.stringify(v, null, 2));
      S.push("```");
      S.push("");
    }
  }
}
S.push("## f-string の書式");
S.push("");
for (const [k, v] of Object.entries(stdlib.f_string_format_specs)) S.push(`- **${k}**: ${Array.isArray(v) ? v.map((x) => "`" + x + "`").join(" ") : v}`);
S.push("");
S.push("## Python との違い（標準ライブラリ）");
S.push("");
for (const d of stdlib.differences) S.push(`- ${d}`);
S.push("");
S.push("## 使えない名前");
S.push("");
S.push(stdlib.not_available.builtins.map((n) => "`" + n + "`").join(" "));
S.push("");
S.push(stdlib.not_available.notes);
S.push("");
S.push("## 例外");
S.push("");
S.push(`- **コードの形式**: \`${errors.code_format.pattern}\` — ${errors.code_format.rule}`);
for (const [k, v] of Object.entries(errors.exception_raise_rules)) S.push(`- **${k}**: ${v}`);
S.push("");
S.push("| 例外 | 親 | 追加の属性 | 説明 |");
S.push("|---|---|---|---|");
for (const [name, e] of Object.entries(errors.exceptions)) {
  S.push(`| \`${name}\` | ${e.parent ? "`" + e.parent + "`" : "—"} | ${cell((e.attributes ?? []).map((a) => "`" + a + "`").join(" "))} | ${cell(e.description ?? "")} |`);
}
S.push("");
S.push("### 捕まえられない停止");
S.push("");
for (const [k, v] of Object.entries(errors.uncatchable)) S.push(`- \`${k}\`: ${v}`);
S.push("");
S.push("### 実行時のエラーコード（Skill・パッケージ・ウィンドウ）");
S.push("");
for (const [k, v] of Object.entries(errors.runtime_codes)) {
  if (typeof v === "string") {
    S.push(`${k}: ${v}`);
    S.push("");
    continue;
  }
  S.push(`**${k}**`);
  S.push("");
  for (const [code, text] of Object.entries(v)) S.push(`- \`${code}\`: ${text}`);
  S.push("");
}
S.push("### 静的検査（`carat check`）のコード");
S.push("");
for (const [k, v] of Object.entries(errors.static_codes)) S.push(`- \`${k}\`: ${typeof v === "string" ? v : JSON.stringify(v)}`);
S.push("");
S.push("### 診断の JSON 形式（`--format json`）");
S.push("");
S.push(errors.diagnostics.description);
S.push("");
S.push("```json");
S.push(JSON.stringify({ item: errors.diagnostics.schema, envelope: errors.diagnostics.envelope }, null, 2));
S.push("```");
S.push("");
S.push("## 既定の上限");
S.push("");
for (const [k, v] of Object.entries(errors.default_limits)) S.push(`- \`${k}\`: ${v}`);
S.push("");
S.push("## JSON Schema のサブセット");
S.push("");
for (const [k, v] of Object.entries(errors.json_schema_subset)) {
  if (Array.isArray(v)) {
    S.push(`- **${k}**:`);
    for (const x of v) S.push(`  - ${x}`);
  } else S.push(`- **${k}**: ${v}`);
}
S.push("");

const outputs = [
  ["docs/API_REFERENCE.md", A.join("\n")],
  ["docs/STDLIB_REFERENCE.md", S.join("\n")],
];
const check = process.argv.includes("--check");
let stale = 0;
for (const [rel, text] of outputs) {
  const p = join(root, rel);
  if (check) {
    const cur = existsSync(p) ? readFileSync(p, "utf8") : null;
    if (cur !== text) {
      console.error(`stale: ${rel}`);
      stale++;
    }
  } else {
    writeFileSync(p, text, "utf8");
    console.log(`wrote ${rel} (${text.split("\n").length} lines)`);
  }
}
process.exit(stale ? 1 : 0);
