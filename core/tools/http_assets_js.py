"""JavaScript ES module static specifier lexer and extractor."""

from dataclasses import dataclass
import json
import re


_REGEX_KEYWORDS = frozenset({
    'return', 'throw', 'case', 'delete', 'void', 'typeof', 'yield', 'await',
    'in', 'instanceof', 'of', 'new', 'else', 'do', 'export', 'default',
})
_CONTROL_PAREN_KEYWORDS = frozenset({'if', 'while', 'for', 'with'})
_MULTI_PUNCT = (
    '>>>=', '===', '!==', '>>>', '>>=', '<<=', '**=', '&&=', '||=', '??=', '...',
    '==', '!=', '<=', '>=', '++', '--', '<<', '>>', '**', '&&', '||', '??',
    '+=', '-=', '*=', '/=', '%=', '&=', '|=', '^=', '=>',
)
_NO_REGEX_PUNCT = frozenset({')', ']', '}', '++', '--'})
_SIMPLE_ESCAPES = {
    'n': '\n', 'r': '\r', 't': '\t', 'b': '\b', 'f': '\f', 'v': '\v',
    '0': '\0', '\\': '\\', "'": "'", '"': '"', '`': '`', '$': '$',
}
_SOURCE_MAP_RE = re.compile(r'(?:\r?\n)?[ \t]*//#\s*sourceMappingURL=[^\r\n]*\r?\n?\Z')


@dataclass(frozen=True)
class _Token:
    kind: str
    value: str
    start: int
    end: int


@dataclass(frozen=True)
class SpecifierOccurrence:
    start: int
    end: int
    specifier: str
    kind: str


def js_string_literal(value):
    return (
        json.dumps(value, ensure_ascii=False)
        .replace('\u2028', '\\u2028')
        .replace('\u2029', '\\u2029')
        .replace('</', '<\\/')
    )


def append_js_comment(text, comment):
    match = _SOURCE_MAP_RE.search(text)
    if match:
        prefix = text[:match.start()]
        sep = '' if not prefix or prefix.endswith('\n') else '\n'
        return prefix + sep + comment + '\n' + text[match.start():].lstrip('\r\n')
    sep = '' if not text or text.endswith('\n') else '\n'
    return text + sep + comment + '\n'


def _decode_js_escape(source, pos, end):
    if pos >= end:
        return '', pos
    ch = source[pos]
    if ch == '\r':
        return '', pos + (2 if pos + 1 < end and source[pos + 1] == '\n' else 1)
    if ch in '\n\u2028\u2029':
        return '', pos + 1
    if ch in _SIMPLE_ESCAPES:
        return _SIMPLE_ESCAPES[ch], pos + 1
    if ch == 'x' and pos + 2 < end:
        hex_part = source[pos + 1:pos + 3]
        if all(c in '0123456789abcdefABCDEF' for c in hex_part):
            return chr(int(hex_part, 16)), pos + 3
    if ch == 'u' and pos + 1 < end:
        if source[pos + 1] == '{':
            close = source.find('}', pos + 2, end)
            if close != -1:
                hex_part = source[pos + 2:close]
                if hex_part and all(c in '0123456789abcdefABCDEF' for c in hex_part):
                    code = int(hex_part, 16)
                    if code <= 0x10FFFF:
                        return chr(code), close + 1
        elif pos + 4 < end:
            hex_part = source[pos + 1:pos + 5]
            if all(c in '0123456789abcdefABCDEF' for c in hex_part):
                return chr(int(hex_part, 16)), pos + 5
    return ch, pos + 1


def _scan_js_string(source, start, quote):
    n = len(source)
    i = start + 1
    out = []
    while i < n:
        ch = source[i]
        if ch == quote:
            return ''.join(out), i + 1
        if ch == '\\':
            decoded, i = _decode_js_escape(source, i + 1, n)
            out.append(decoded)
            continue
        if ch in '\r\n':
            return ''.join(out), i
        out.append(ch)
        i += 1
    return ''.join(out), n


def _scan_js_template(source, start, is_start):
    n = len(source)
    i = start + 1
    out = []
    while i < n:
        ch = source[i]
        if ch == '`':
            kind = 'TEMPLATE_NO_SUB' if is_start else 'TEMPLATE_TAIL'
            return _Token(kind, ''.join(out), start, i + 1), i + 1
        if ch == '$' and i + 1 < n and source[i + 1] == '{':
            kind = 'TEMPLATE_HEAD' if is_start else 'TEMPLATE_MID'
            return _Token(kind, ''.join(out), start, i + 2), i + 2
        if ch == '\\':
            decoded, i = _decode_js_escape(source, i + 1, n)
            out.append(decoded)
            continue
        if ch == '\r':
            out.append('\n')
            i += 2 if i + 1 < n and source[i + 1] == '\n' else 1
            continue
        out.append(ch)
        i += 1
    kind = 'TEMPLATE_NO_SUB' if is_start else 'TEMPLATE_TAIL'
    return _Token(kind, ''.join(out), start, n), n


def _scan_js_regex(source, start):
    n = len(source)
    i = start + 1
    in_class = False
    while i < n:
        ch = source[i]
        if ch in '\r\n\u2028\u2029':
            return None
        if ch == '\\':
            i += 2
            continue
        if ch == '[':
            in_class = True
        elif ch == ']' and in_class:
            in_class = False
        elif ch == '/' and not in_class:
            i += 1
            while i < n and (source[i].isalpha() or source[i] in '_$'):
                i += 1
            return i
        i += 1
    return None


def _tokenize_js(source):
    tokens = []
    n = len(source)
    i = 0
    if source.startswith('#!'):
        nl = source.find('\n')
        i = n if nl == -1 else nl + 1

    brace_depth = 0
    template_braces = []
    paren_allows_regex = []
    regex_allowed = True

    while i < n:
        ch = source[i]
        if ch.isspace() or ch == '\ufeff':
            i += 1
            continue
        if ch == '/' and i + 1 < n:
            nxt = source[i + 1]
            if nxt == '/':
                i += 2
                while i < n and source[i] not in '\r\n\u2028\u2029':
                    i += 1
                continue
            if nxt == '*':
                end = source.find('*/', i + 2)
                i = n if end == -1 else end + 2
                continue
            if regex_allowed:
                end = _scan_js_regex(source, i)
                if end is not None:
                    tokens.append(_Token('REGEX', source[i:end], i, end))
                    i = end
                    regex_allowed = False
                    continue
        if ch in ('"', "'"):
            value, end = _scan_js_string(source, i, ch)
            tokens.append(_Token('STRING', value, i, end))
            i = end
            regex_allowed = False
            continue
        if ch == '`':
            tok, i = _scan_js_template(source, i, True)
            tokens.append(tok)
            if tok.kind == 'TEMPLATE_HEAD':
                template_braces.append(brace_depth)
                brace_depth += 1
                regex_allowed = True
            else:
                regex_allowed = False
            continue
        if ch == '}' and template_braces and brace_depth - 1 == template_braces[-1]:
            brace_depth -= 1
            tok, i = _scan_js_template(source, i, False)
            tokens.append(tok)
            if tok.kind == 'TEMPLATE_MID':
                brace_depth += 1
                regex_allowed = True
            else:
                template_braces.pop()
                regex_allowed = False
            continue
        if ch.isdigit() or (ch == '.' and i + 1 < n and source[i + 1].isdigit()):
            start = i
            i += 1
            while i < n and (source[i].isalnum() or source[i] in '._'):
                if source[i] in 'eE' and i + 1 < n and source[i + 1] in '+-':
                    i += 2
                    continue
                i += 1
            tokens.append(_Token('NUMBER', source[start:i], start, i))
            regex_allowed = False
            continue
        if ch.isalpha() or ch in '_$':
            start = i
            i += 1
            while i < n and (source[i].isalnum() or source[i] in '_$'):
                i += 1
            ident = source[start:i]
            tokens.append(_Token('IDENT', ident, start, i))
            regex_allowed = ident in _REGEX_KEYWORDS
            continue
        if ch == '?' and i + 1 < n and source[i + 1] == '.' and not (
            i + 2 < n and source[i + 2].isdigit()
        ):
            tokens.append(_Token('PUNCT', '?.', i, i + 2))
            i += 2
            regex_allowed = True
            continue
        matched = None
        for op in _MULTI_PUNCT:
            if source.startswith(op, i):
                matched = op
                break
        if matched is not None:
            tokens.append(_Token('PUNCT', matched, i, i + len(matched)))
            i += len(matched)
            regex_allowed = matched not in _NO_REGEX_PUNCT
            continue
        if ch == '{':
            brace_depth += 1
        elif ch == '}' and brace_depth > 0:
            brace_depth -= 1
        elif ch == '(':
            prev = tokens[-1] if tokens else None
            paren_allows_regex.append(
                bool(prev and prev.kind == 'IDENT' and prev.value in _CONTROL_PAREN_KEYWORDS)
            )
        elif ch == ')':
            after_control = paren_allows_regex.pop() if paren_allows_regex else False
            tokens.append(_Token('PUNCT', ')', i, i + 1))
            i += 1
            regex_allowed = after_control
            continue
        tokens.append(_Token('PUNCT', ch, i, i + 1))
        i += 1
        regex_allowed = ch not in _NO_REGEX_PUNCT
    return tokens


def _find_matching_paren(tokens, open_idx):
    depth = 0
    for idx in range(open_idx, len(tokens)):
        tok = tokens[idx]
        if tok.kind == 'PUNCT':
            if tok.value == '(':
                depth += 1
            elif tok.value == ')':
                depth -= 1
                if depth == 0:
                    return idx
    return None


def parse_js_specifiers(source):
    """Extract static import, export...from, and static import("literal") specifiers."""
    tokens = _tokenize_js(source)
    occurrences = []
    n = len(tokens)
    i = 0

    while i < n:
        tok = tokens[i]
        is_member = i > 0 and tokens[i - 1].kind == 'PUNCT' and tokens[i - 1].value in ('.', '?.')
        if tok.kind == 'IDENT' and tok.value == 'import' and not is_member and i + 1 < n:
            nxt = tokens[i + 1]
            if nxt.kind == 'PUNCT' and nxt.value in (':', '.'):
                i += 1
                continue
            if nxt.kind == 'STRING':
                occurrences.append(SpecifierOccurrence(nxt.start, nxt.end, nxt.value, 'import'))
                i += 2
                continue
            if nxt.kind == 'PUNCT' and nxt.value == '(':
                close = _find_matching_paren(tokens, i + 1)
                if close is not None:
                    is_method = (
                        close + 1 < n
                        and tokens[close + 1].kind == 'PUNCT'
                        and tokens[close + 1].value == '{'
                    )
                    if not is_method:
                        arg_tokens = []
                        depth = 0
                        for k in range(i + 2, close):
                            tk = tokens[k]
                            if tk.kind == 'PUNCT' and tk.value in ('(', '[', '{'):
                                depth += 1
                            elif tk.kind == 'PUNCT' and tk.value in (')', ']', '}'):
                                depth -= 1
                            elif depth == 0 and tk.kind == 'PUNCT' and tk.value == ',':
                                break
                            arg_tokens.append(tk)
                        if len(arg_tokens) == 1 and arg_tokens[0].kind in ('STRING', 'TEMPLATE_NO_SUB'):
                            arg = arg_tokens[0]
                            occurrences.append(
                                SpecifierOccurrence(arg.start, arg.end, arg.value, 'dynamic')
                            )
                i += 1
                continue
            brace_depth = 0
            j = i + 1
            found = None
            while j < n:
                tj = tokens[j]
                if tj.kind == 'PUNCT' and tj.value == '{':
                    brace_depth += 1
                elif tj.kind == 'PUNCT' and tj.value == '}':
                    brace_depth -= 1
                    if brace_depth < 0:
                        break
                elif (
                    brace_depth == 0
                    and j > i + 1
                    and tj.kind == 'IDENT'
                    and tj.value == 'from'
                    and j + 1 < n
                    and tokens[j + 1].kind == 'STRING'
                ):
                    found = j + 1
                    break
                elif tj.kind == 'PUNCT' and tj.value not in ('*', ',', '{', '}'):
                    break
                elif tj.kind not in ('IDENT', 'STRING', 'PUNCT'):
                    break
                j += 1
            if found is not None:
                st = tokens[found]
                occurrences.append(SpecifierOccurrence(st.start, st.end, st.value, 'import'))
                i = found + 1
                continue
        elif tok.kind == 'IDENT' and tok.value == 'export' and not is_member and i + 1 < n:
            nxt = tokens[i + 1]
            if nxt.kind == 'PUNCT' and nxt.value == '*':
                if (
                    i + 3 < n
                    and tokens[i + 2].kind == 'IDENT'
                    and tokens[i + 2].value == 'from'
                    and tokens[i + 3].kind == 'STRING'
                ):
                    st = tokens[i + 3]
                    occurrences.append(SpecifierOccurrence(st.start, st.end, st.value, 'export'))
                    i += 4
                    continue
                if (
                    i + 5 < n
                    and tokens[i + 2].kind == 'IDENT'
                    and tokens[i + 2].value == 'as'
                    and tokens[i + 3].kind in ('IDENT', 'STRING')
                    and tokens[i + 4].kind == 'IDENT'
                    and tokens[i + 4].value == 'from'
                    and tokens[i + 5].kind == 'STRING'
                ):
                    st = tokens[i + 5]
                    occurrences.append(SpecifierOccurrence(st.start, st.end, st.value, 'export'))
                    i += 6
                    continue
            elif nxt.kind == 'PUNCT' and nxt.value == '{':
                j = i + 2
                valid = True
                while j < n:
                    tj = tokens[j]
                    if tj.kind == 'PUNCT' and tj.value == '}':
                        break
                    if tj.kind not in ('IDENT', 'STRING') and not (
                        tj.kind == 'PUNCT' and tj.value == ','
                    ):
                        valid = False
                        break
                    j += 1
                if (
                    valid
                    and j + 2 < n
                    and tokens[j].kind == 'PUNCT'
                    and tokens[j].value == '}'
                    and tokens[j + 1].kind == 'IDENT'
                    and tokens[j + 1].value == 'from'
                    and tokens[j + 2].kind == 'STRING'
                ):
                    st = tokens[j + 2]
                    occurrences.append(SpecifierOccurrence(st.start, st.end, st.value, 'export'))
                    i = j + 3
                    continue
        i += 1
    return occurrences
