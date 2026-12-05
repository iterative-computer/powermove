// The agent-script type checker: TypeScript's own checker, run in V8 over
// the es2022 lib, the run's `pm` declarations and one script. Source files
// are parsed once and reused while their text is unchanged; each check builds
// a program that reuses the previous one.
"use strict";
(() => {
  const OPTIONS = {
    strict: true,
    noEmit: true,
    noLib: true,
    skipLibCheck: true,
    skipDefaultLibCheck: true,
    noResolve: true,
    allowUnreachableCode: true,
    noFallthroughCasesInSwitch: false,
    target: ts.ScriptTarget.ES2022,
    module: ts.ModuleKind.None,
    types: [],
  };
  const SF_OPTS = {
    languageVersion: ts.ScriptTarget.ES2022,
    jsDocParsingMode: ts.JSDocParsingMode.ParseNone,
  };
  const LIB = "lib.es2022.d.ts";
  const DECLS = "pm.d.ts";
  const SCRIPT = "script.ts";
  const files = new Map(); // name -> { text, file }
  let previous;

  const source = (name, text) => {
    const known = files.get(name);
    if (known && known.text === text) return known.file;
    const file = ts.createSourceFile(name, text, SF_OPTS, true, ts.ScriptKind.TS);
    files.set(name, { text, file });
    return file;
  };
  const host = {
    getSourceFile: (name) => files.get(name)?.file,
    getDefaultLibFileName: () => LIB,
    writeFile: () => {},
    getCurrentDirectory: () => "/",
    getDirectories: () => [],
    fileExists: (name) => files.has(name),
    readFile: (name) => files.get(name)?.text,
    getCanonicalFileName: (name) => name,
    useCaseSensitiveFileNames: () => true,
    getNewLine: () => "\n",
    jsDocParsingMode: ts.JSDocParsingMode.ParseNone,
  };

  // The deepest node that starts at `pos` and ends within `end`.
  const nodeAt = (file, pos, end) => {
    let found;
    const visit = (node) => {
      if (node.getStart(file) <= pos && node.end >= end) {
        if (node.getStart(file) === pos) found = node;
        ts.forEachChild(node, visit);
      }
    };
    visit(file);
    return found;
  };
  const distance = (a, b) => {
    a = a.toLowerCase();
    b = b.toLowerCase();
    const row = Array.from({ length: b.length + 1 }, (_, i) => i);
    for (let i = 1; i <= a.length; i++) {
      let last = row[0];
      row[0] = i;
      for (let j = 1; j <= b.length; j++) {
        const keep = row[j];
        row[j] = Math.min(row[j] + 1, row[j - 1] + 1, last + (a[i - 1] === b[j - 1] ? 0 : 1));
        last = keep;
      }
    }
    return row[b.length];
  };
  // Closest first: a value that contains what was written (or the reverse),
  // then by edit distance.
  const closest = (written, values) => {
    const w = String(written).toLowerCase();
    const score = (v) => {
      const s = String(v).toLowerCase();
      return (s.includes(w) || w.includes(s) ? 0 : 100) + distance(w, s);
    };
    return [...values].sort((a, b) => score(a) - score(b));
  };
  const literals = (checker, type) => {
    if (!type) return [];
    if (type.flags & ts.TypeFlags.TypeParameter) type = checker.getBaseConstraintOfType(type);
    if (!type) return [];
    const parts = type.isUnion() ? type.types : [type];
    return parts.filter((t) => t.isStringLiteral() || t.isNumberLiteral()).map((t) => t.value);
  };
  const quote = (v) => (typeof v === "string" ? JSON.stringify(v) : String(v));
  const listed = (values, written) => {
    const ordered = written === undefined ? values : closest(written, values);
    if (ordered.length <= 40) return ordered.map(quote).join(", ");
    return `${ordered.slice(0, 12).map(quote).join(", ")} … (${ordered.length} in all)`;
  };
  // What a wrong value could have been: the closest valid literals, or the
  // object's valid keys.
  const hint = (checker, file, d) => {
    if (d.start === undefined) return "";
    let node = nodeAt(file, d.start, d.start + (d.length ?? 0));
    if (!node) return "";
    if (ts.isIdentifier(node) && node.parent && ts.isPropertyAssignment(node.parent) && node.parent.name === node
      && d.code !== 2353 && d.code !== 2561) {
      // A wrong value is reported at its key: look at the value.
      node = node.parent.initializer;
    }
    if (ts.isIdentifier(node) && node.parent && ts.isPropertyAssignment(node.parent) && node.parent.name === node) {
      // An unknown key in an object literal.
      const object = node.parent.parent;
      const type = checker.getContextualType(object);
      if (!type) return "";
      const keys = checker.getPropertiesOfType(checker.getApparentType(checker.getNonNullableType(type))).map((p) => p.name);
      if (!keys.length) return "";
      const best = closest(node.text, keys);
      return `${d.code === 2561 ? "" : ` Did you mean ${quote(best[0])}?`} Valid keys: ${listed(keys)}.`;
    }
    if (ts.isStringLiteral(node) || ts.isNumericLiteral(node) || ts.isNoSubstitutionTemplateLiteral(node)
      || (ts.isPrefixUnaryExpression(node) && ts.isNumericLiteral(node.operand))) {
      const written = ts.isPrefixUnaryExpression(node) ? -Number(node.operand.text)
        : ts.isNumericLiteral(node) ? Number(node.text) : node.text;
      let values = literals(checker, checker.getContextualType(node));
      if (!values.length && node.parent && ts.isPropertyAssignment(node.parent)) {
        values = literals(checker, checker.getContextualType(node.parent.initializer));
      }
      if (values.length < 2) return "";
      const best = closest(written, values);
      return ` Did you mean ${quote(best[0])}? Valid values: ${listed(values, written)}.`;
    }
    return "";
  };

  // Checks `script` (already wrapped by the host) against cached `decls`.
  // Returns [{line, column, code, message}] with 1-based lines and columns of
  // the wrapped text.
  const runCheck = (script) => {
    const file = source(SCRIPT, script);
    const program = ts.createProgram({ rootNames: [LIB, DECLS, SCRIPT], options: OPTIONS, host, oldProgram: previous });
    previous = program;
    const syn = program.getSyntacticDiagnostics(file);
    const sem = program.getSemanticDiagnostics(file);
    if (syn.length === 0 && sem.length === 0) return "[]";
    const checker = program.getTypeChecker();
    const found = syn.length === 0 ? sem : sem.length === 0 ? syn : [...syn, ...sem];
    return JSON.stringify(found.slice(0, 20).map((d) => {
      const at = d.start === undefined ? { line: 0, character: 0 } : file.getLineAndCharacterOfPosition(d.start);
      return {
        line: at.line + 1,
        column: at.character + 1,
        code: d.code,
        message: ts.flattenDiagnosticMessageText(d.messageText, "\n") + hint(checker, file, d),
      };
    }));
  };
  globalThis.__lib = (text) => void source(LIB, text);
  globalThis.__check = (decls, script) => {
    if (decls !== null && decls !== undefined) source(DECLS, decls);
    return runCheck(script);
  };
  globalThis.__checkScript = (script) => runCheck(script);
  globalThis.__warm = () => {
    source(DECLS, `
      type LayerId = string & { readonly __kind: "layer" };
      type EffectId = "colorCurves" | "blur";
      interface EffectParams { colorCurves: { amount?: number; mode?: 0 | 1 }; blur: { amount?: number } }
      declare namespace pm {
        namespace layers { function add(kind: "solid", opts?: { name?: string; duration?: number }): Promise<LayerId>; function first(): Promise<LayerId>; }
        namespace effects { function add<E extends EffectId>(layer: LayerId, effect: E, params?: EffectParams[E]): Promise<{ id: string }>; }
      }
    `);
    for (let i = 0; i < 25; i++) {
      runCheck(`async function __main() { const l = await pm.layers.add("solid", { name: "w${i}", duration: 1 }); await pm.effects.add(l, "colorCurves", { amount: ${i}, mode: 0 }); return l;\n}`);
    }
    return "ok";
  };
  // Every declaration error in `decls` itself (tests keep the API clean).
  globalThis.__checkDeclarations = (decls) => {
    source(DECLS, decls);
    source(SCRIPT, "");
    const options = { ...OPTIONS, skipLibCheck: false };
    const program = ts.createProgram({ rootNames: [LIB, DECLS, SCRIPT], options, host });
    const file = files.get(DECLS).file;
    return JSON.stringify([...program.getSyntacticDiagnostics(file), ...program.getSemanticDiagnostics(file)].map((d) => {
      const at = file.getLineAndCharacterOfPosition(d.start ?? 0);
      return `pm.d.ts:${at.line + 1}:${at.character + 1} ${ts.flattenDiagnosticMessageText(d.messageText, "\n")}`;
    }));
  };
})();
