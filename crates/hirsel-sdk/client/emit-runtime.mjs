import path from 'node:path';
import {fileURLToPath} from 'node:url';
import ts from 'typescript';

const root = path.dirname(fileURLToPath(import.meta.url));
const outDir = process.argv[2] ?? 'dist';
const parsed = ts.parseJsonConfigFileContent({
  extends: './tsconfig.json',
  compilerOptions: {outDir, types: []},
  include: [],
  files: ['durable-browser.ts', 'live.ts', 'local.ts', 'local-feed.ts', 'memory.ts', 'signals.ts', 'testing.ts'],
}, ts.sys, root);
const program = ts.createProgram(parsed.fileNames, parsed.options);
const checker = program.getTypeChecker();
const f = ts.factory;

function check(diagnostics) {
  if (diagnostics.length === 0) return;
  process.stderr.write(ts.formatDiagnosticsWithColorAndContext(diagnostics, {
    getCurrentDirectory: ts.sys.getCurrentDirectory,
    getCanonicalFileName: file => file,
    getNewLine: () => ts.sys.newLine,
  }));
  process.exit(1);
}

function templates(node) {
  return (node.typeParameters ?? []).map(p => {
    const constraint = p.constraint ? `{${p.constraint.getText()}} ` : '';
    const name = p.name.getText();
    return `@template ${constraint}${p.default ? `[${name}=${p.default.getText()}]` : name}`;
  });
}
function annotations(node) {
  const tags = templates(node);
  for (const [i, p] of (node.parameters ?? []).entries()) {
    if (p.name.getText() === 'this') {
      tags.push(`@this {${p.type.getText()}}`);
      continue;
    }
    // Preserve the contextual type attached to a surrounding node.
    if (!p.type) continue;
    const rest = p.dotDotDotToken && ts.isArrayTypeNode(p.type);
    const type = rest ? p.type.elementType.getText() : p.type.getText();
    const name = ts.isIdentifier(p.name) ? p.name.text : `arg${i}`;
    const optional = p.questionToken || p.initializer;
    tags.push(`@param {${rest ? '...' : ''}${type}} ${optional ? `[${name}]` : name}`);
  }
  if (node.type) tags.push(`@returns {${node.type.getText()}}`);
  return tags;
}
function comment(node, tags) {
  if (tags.length) {
    ts.addSyntheticLeadingComment(node, ts.SyntaxKind.MultiLineCommentTrivia,
      '*\n * ' + tags.join('\n * ') + '\n ', true);
  }
  return node;
}
// TypeScript strips annotations before writing JS. Preserve them as JSDoc so
// projects that include the emitted JS can type-check it directly.
const preserveTypes = context => {
  // Keep the JSDoc line breaks inside parentheses even after return or yield.
  const cast = (expr, type) => f.createParenthesizedExpression(
    comment(f.createParenthesizedExpression(expr), [`@type {${type}}`]));
  const typeOf = node => checker.typeToString(checker.getTypeAtLocation(node), node,
      ts.TypeFormatFlags.NoTruncation | ts.TypeFormatFlags.UseFullyQualifiedType)
    .replace(/import\("([^"]+)"\)/g, (full, imported) => {
      const relative = path.relative(root, imported);
      return relative.startsWith('..') ? full : `import("./${relative.split(path.sep).join('/')}.js")`;
    });
  function visit(node) {
    if (ts.isImportDeclaration(node) && node.importClause) {
      const names = node.importClause.namedBindings;
      if (names && ts.isNamedImports(names)) {
        const entries = names.elements.filter(name => node.importClause.isTypeOnly || name.isTypeOnly);
        if (entries.length) {
          const names = entries.map(e => e.getText().replace(/^type\s+/, '')).join(', ');
          const typeImport = comment(f.createNotEmittedStatement(node), [
            `@import {${names}} from ${node.moduleSpecifier.getText()}`,
          ]);
          return [typeImport, node];
        }
      }
    } else if (ts.isTypeAliasDeclaration(node) || ts.isInterfaceDeclaration(node)) {
      const parts = ts.isTypeAliasDeclaration(node) ? node.type.getText() :
        [...(node.heritageClauses ?? []).flatMap(c => c.types.map(t => t.getText())),
          '{ ' + node.members.map(m => m.getText().replace(/;$/, '')).join('; ') + ' }'].join(' & ');
      return [comment(f.createNotEmittedStatement(node), [
        ...templates(node), `@typedef {${parts}} ${node.name.text}`]), node];
    } else if (ts.isAsExpression(node) || ts.isTypeAssertionExpression(node)) {
      return cast(ts.visitNode(node.expression, visit), node.type.getText());
    } else if (ts.isNonNullExpression(node)) {
      return cast(ts.visitNode(node.expression, visit), typeOf(node));
    } else if (ts.isNewExpression(node) && node.typeArguments?.length) {
      return cast(ts.visitEachChild(node, visit, context), typeOf(node));
    } else if (ts.isCallExpression(node) && node.typeArguments?.length &&
      (ts.isIdentifier(node.expression) || ts.isPropertyAccessExpression(node.expression))) {
      const args = node.typeArguments.map(type => type.getText()).join(', ');
      const callable = cast(ts.visitNode(node.expression, visit),
        `typeof ${node.expression.getText()}<${args}>`);
      return f.updateCallExpression(node, callable, undefined, node.arguments.map(arg => ts.visitNode(arg, visit)));
    } else if (ts.isFunctionLike(node) && node.body) {
      const tags = annotations(node);
      const emitted = ts.visitEachChild(node, visit, context);
      if (!tags.length) return emitted;
      const annotated = comment(emitted, tags);
      return ts.isArrowFunction(node) || ts.isFunctionExpression(node)
        ? f.createParenthesizedExpression(annotated) : annotated;
    } else if (ts.isClassLike(node)) {
      comment(node, [...templates(node), ...(node.heritageClauses ?? []).flatMap(c =>
        c.types.map(t => `@${c.token === ts.SyntaxKind.ImplementsKeyword ? 'implements' : 'extends'} {${t.getText()}}`))]);
    } else if (ts.isVariableStatement(node)) {
      const declarations = node.declarationList.declarations;
      if (declarations.some(d => d.type)) {
        return declarations.map(d => {
          let declaration = ts.visitEachChild(d, visit, context);
          if (d.exclamationToken && d.type && !d.initializer) {
            declaration = f.updateVariableDeclaration(declaration, declaration.name,
              declaration.exclamationToken, declaration.type,
              cast(cast(f.createIdentifier('undefined'), 'unknown'), d.type.getText()));
          }
          const list = f.updateVariableDeclarationList(node.declarationList, [declaration]);
          const statement = f.updateVariableStatement(node, node.modifiers, list);
          return d.type ? comment(statement, [`@type {${d.type.getText()}}`]) : statement;
        });
      }
    } else if (ts.isPropertyDeclaration(node) && node.type) {
      const type = node.type.getText();
      if (node.exclamationToken && !node.initializer) {
        const value = cast(cast(f.createIdentifier('undefined'), 'unknown'), type);
        node = f.updatePropertyDeclaration(node, node.modifiers, node.name, node.exclamationToken,
          node.type, value);
      }
      comment(node, [`@type {${node.questionToken ? `(${type}) | undefined` : type}}`]);
    }
    return ts.visitEachChild(node, visit, context);
  }
  return sf => ts.visitNode(sf, visit);
};
check([...parsed.errors, ...ts.getPreEmitDiagnostics(program)]);
check(program.emit(undefined, undefined, undefined, false, {before: [preserveTypes]}).diagnostics);

// The Node storage driver and the opt-in Tap entry use their declarations for
// type checking. Browser runtime JS also preserves annotations for checkJs.
const extras = ts.parseJsonConfigFileContent({
  extends: './tsconfig.json',
  compilerOptions: {outDir, types: ['node'], typeRoots: ['./node_modules/@types']},
  include: [],
  files: ['node.ts', 'tap.ts'],
}, ts.sys, root);
const extrasProgram = ts.createProgram(extras.fileNames, extras.options);
check([...extras.errors, ...ts.getPreEmitDiagnostics(extrasProgram)]);
const extraFiles = new Set(['node.js', 'node.d.ts', 'node-kept.js', 'node-kept.d.ts', 'tap.js', 'tap.d.ts']);
check(extrasProgram.emit(undefined, (file, contents, bom) => {
  if (!extraFiles.has(path.basename(file))) return;
  const source = file.endsWith('.js') ? '// @ts-nocheck\n' + contents : contents;
  ts.sys.writeFile(file, source, bom);
}).diagnostics);
