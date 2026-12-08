/// <reference types="tree-sitter-cli/dsl" />

const keywords = [
  'fn', 'let', 'mut', 'match', 'if', 'else', 'loop', 'while', 'for', 'in',
  'break', 'continue', 'return', 'take', 'copy', 'view', 'type', 'resource',
  'scoped', 'region', 'pub', 'opaque', 'const', 'where', 'true',
  'false', 'bytes',
];
const bounds = [
  'plain', 'shareable', 'send', 'cross', 'key', 'ordered', 'integer', 'float',
  'packed', 'streamable', 'codec', 'inert', 'noalloc_drop',
];
const digits = /[0-9](_?[0-9])*/;
const hex = /[0-9a-fA-F]/;
const simpleEscape = /[\\'"nrt0]/;
const asciiHexEscape = seq('x', /[0-7]/, hex);
const byteEscape = seq('\\', choice(simpleEscape, seq('x', hex, hex)));
const stringEscape = seq('\\', choice(simpleEscape, asciiHexEscape, /u\{[0-9a-fA-F]{1,6}\}/));

const stringContents = repeat(choice(
  /[^"\\\x00-\x1f\x7f\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]/, stringEscape,
));

function nonempty(rule) {
  return seq(rule, repeat(seq(',', rule)), optional(','));
}

function commaList(rule) {
  return optional(nonempty(rule));
}

function separated(rule, separator) {
  return optional(seq(rule, repeat(seq(separator, rule)), optional(separator)));
}

function infix(left, operator, right) {
  return seq(field('left', left), field('operator', operator), field('right', right));
}

const binaryTiers = [
  ['range', 'logical_or', ['..', '..='], false],
  ['logical_or', 'logical_and', ['||']],
  ['logical_and', 'comparison', ['&&']],
  ['comparison', 'bit_or', ['==', '!=', '<', '<=', '>', '>='], false],
  ['bit_or', 'bit_xor', ['|']],
  ['bit_xor', 'bit_and', ['^']],
  ['bit_and', 'shift', ['&']],
  ['shift', 'sum', ['<<', '>>']],
  ['sum', 'product', ['+', '-']],
  ['product', 'prefix', ['*', '/', '%']],
];

const binaryRules = Object.fromEntries(binaryTiers.flatMap(([tier, operand, operators, leftAssociative = true]) => {
  const rule = `_${tier}`;
  const operation = `_${tier}_operation`;
  return [
    [rule, $ => choice($[`_${operand}`], alias($[operation], $.binary_expression))],
    [operation, $ => infix(
      $[leftAssociative ? rule : `_${operand}`],
      operators.length === 1 ? operators[0] : choice(...operators),
      $[`_${operand}`],
    )],
  ];
}));

// Declaration-only keywords have no terminal in the data grammar. Exclude them
// lexically there, so removing item productions cannot turn them into identifiers.
const itemWords = ['type', 'resource', 'pub', 'opaque', 'const', 'where'];
function excluding(words, first = true) {
  const letters = [...new Set(words.filter(Boolean).map(word => word[0]))];
  const alphabet = first ? 'abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ' : 'abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_';
  const rest = [...alphabet].filter(c => !letters.includes(c)).join('');
  const paths = [new RegExp('[' + rest + '][a-zA-Z0-9_]*')];
  if (first) paths.push(/_[a-zA-Z0-9_]+/);
  for (const letter of letters) {
    const tails = words.filter(word => word.startsWith(letter)).map(word => word.slice(1));
    const continuation = excluding(tails, false);
    paths.push(seq(letter, tails.includes('') ? continuation : optional(continuation)));
  }
  return choice(...paths);
}

module.exports = (name, entry, data = false) => grammar({
  name,

  word: $ => $.identifier,
  reserved: { global: _ => data ? keywords.filter(w => !itemWords.includes(w)) : keywords },
  extras: $ => [/[ \t]/, $._trivia_newline, $.line_comment],

  externals: $ => [
    $.line_comment, $.raw_string_literal, $.raw_byte_string_literal,
    $._expression_newline, $._entry_newline, $._exit_newline, $._trivia_newline,
    $._item_newline, $.steps_mode, $._projection_dot, $._error_recovery, $._bytes_mode,
    $.raw_line, $._raw_line_break,
    ...(data ? [] : [$._statement_type_arguments, $._nested_type_arguments, $._call_type_close]),
  ],

  conflicts: $ => [
    [$.let_statement, $._pattern_atom],
    [$.binding_pattern],
  ],

  rules: {
    ...entry,
    _item: $ => choice(
      $.function_definition, $.function_signature, $.type_definition,
      $.constant_definition, $.clone_definition,
    ),
    visibility: _ => choice('pub', 'pkg'),
    attribute: $ => seq('@', choice('test', 'codec_value', ...(data ? [] : ['private_kernel']), seq('compact', '(', choice('u16', 'u32', 'u64'), ')'),
      seq('validate', '(', field('hook', $.identifier), ')'))),
    function_definition: $ => seq(
      repeat($.attribute), optional($.visibility), optional('cold'), 'fn', field('name', $.identifier),
      $._function_header, field('body', $.block),
    ),
    function_signature: $ => prec.right(seq(
      repeat($.attribute), optional($.visibility), optional('cold'), 'fn', field('name', $.identifier),
      $._function_header,
    )),
    clone_definition: $ => seq(
      repeat($.attribute), 'clone', $._function_header, field('body', $.block),
    ),
    _function_header: $ => seq(
      optional($.generic_parameters), field('parameters', $.parameters),
      optional($._return_type), optional('waits'), optional('noalloc'), optional($.where_clause),
    ),
    _return_type: $ => seq('->', field('return_type', $.type)),
    parameters: $ => seq('(', commaList($.parameter), ')'),
    parameter: $ => seq(optional($._mode), field('name', choice($.identifier, '_')), ':', field('type', $.type)),
    _mode: $ => choice('take', 'mut', 'bytes', $.steps_mode),
    where_clause: $ => seq('where', $.outlives, repeat(seq(',', $.outlives))),
    outlives: $ => seq($.type_path, ':', $.type_path),
    generic_parameters: $ => seq('[', nonempty($.generic_parameter), ']'),
    generic_parameter: $ => seq(optional('in'), field('name', $.identifier), optional(seq(':', $.bounds))),
    bounds: $ => prec.right(seq($._bound, repeat(seq('+', $._bound)))),
    _bound: _ => choice(...bounds),
    constant_definition: $ => seq(
      repeat($.attribute), choice(
        seq(optional($.visibility), 'const', field('name', $.identifier)),
        seq('const', field('name', '_')),
      ),
      ':', field('type', $.type), optional(seq('=', field('value', $._expression))),
    ),
    type_definition: $ => prec.right(seq(
      repeat($.attribute), optional(seq($.visibility, optional('opaque'))), optional(choice('resource', 'scoped')),
      'type', field('name', $.identifier), optional($.generic_parameters),
      optional(seq(':', $.bounds, repeat($.former_path), optional($.codec_via))), optional($.grant),
      optional(choice($.fields, seq('=', choice($.variants, field('alias', $.type))))),
      optional($.drop_definition),
    )),
    codec_via: $ => seq(
      'via', field('type', $.type), '(', 'to', ':', field('to', $.identifier),
      ',', 'from', ':', field('from', $.identifier), ')',
    ),
    former_path: $ => seq('was', $.identifier, repeat(seq('.', $.identifier))),
    earlier_name: $ => seq('was', field('name', $.identifier)),
    _field_earlier_name: $ => seq('was', field('name', $._member_name)),
    _member_name: $ => choice($.identifier, alias(choice(...keywords, 'bound'), $.identifier)),
    grant: $ => seq('grant', 'bytes', $.integer_literal),
    fields: $ => seq('{', separated($.field_definition, choice(',', $._entry_newline)), '}'),
    field_definition: $ => seq(
      optional('removed'), field('name', choice($._member_name, alias('removed', $.identifier))),
      ':', field('type', $.type),
      repeat(alias($._field_earlier_name, $.earlier_name)),
      optional(seq('=', field('default', choice($._scalar, alias('None', $.identifier))))),
    ),
    variants: $ => choice(
      seq($.variant, repeat1(seq('|', $.variant))),
      alias($._single_variant, $.variant),
    ),
    _single_variant: $ => choice(
      seq(field('name', $.identifier), $.payload, repeat($.earlier_name)),
      seq(field('name', $.identifier), repeat1($.earlier_name)),
      seq('removed', field('name', $.identifier), optional($.payload), repeat($.earlier_name)),
    ),
    variant: $ => seq(
      optional('removed'), field('name', $.identifier), optional($.payload), repeat($.earlier_name),
    ),
    payload: $ => seq('(', optional(choice(
      nonempty(alias($._positional_payload, $.payload_field)),
      nonempty(alias($._labelled_payload, $.payload_field)),
    )), ')'),
    _positional_payload: $ => field('type', $.type),
    _labelled_payload: $ => seq(field('name', $._member_name), ':', field('type', $.type)),
    drop_definition: $ => seq(
      'drop', '(', field('name', $.identifier), ')', optional('noalloc'), field('body', $.block),
    ),

    type: $ => prec.right(seq($._type_atom, optional($.anchor))),
    _type_atom: $ => choice($.type_path, $.generic_type, $.tuple_type, $.callable_type),
    type_path: $ => prec.right(seq($.identifier, repeat(seq('.', $.identifier)))),
    generic_type: $ => seq(field('name', $.type_path), '[', nonempty($._type_argument), ']'),
    _type_argument: $ => choice($.type, $.anchor, $.integer_literal),
    tuple_type: $ => seq('(', commaList($.type), ')'),
    anchor: $ => seq('in', $.type_path),
    callable_type: $ => prec.right(seq(
      optional(seq(choice('scoped', 'own'), optional(seq('[', $.callable_bounds, ']')))),
      'fn', '(', commaList($.callable_parameter), ')', optional($._return_type), optional('waits'), optional('noalloc'),
    )),
    callable_bounds: $ => seq(choice('view', $._bound), repeat(seq('+', choice('view', $._bound)))),
    callable_parameter: $ => seq(
      optional($._mode), optional(seq(field('name', $.identifier), ':')), field('type', $.type),
    ),

    block: $ => seq('{', repeat(choice(seq($._statement, choice(';', $._expression_newline)), ';')),
      optional($._statement), '}'),
    _statement: $ => choice($.let_statement, $.assignment, $._expression),
    let_statement: $ => prec.right(seq(
      'let', optional('mut'),
      choice(
        seq(field('pattern', $._pattern), optional(seq(':', field('type', $._slot_type))),
          '=', field('value', $._expression), optional(seq('else', field('alternative', $.block)))),
        seq(field('pattern', $.binding_pattern), ':', field('type', $._slot_type)),
      ),
    )),
    _slot_type: $ => prec.right(seq($._type_atom, optional(seq($.anchor, repeat(seq(',', $.type_path)))))),
    assignment: $ => infix($._range, choice(
      '=', '+=', '-=', '*=', '/=', '%=', '<<=', '>>=', '&=', '|=', '^=',
    ), $._expression),
    _condition: $ => choice($._expression, $.let_condition),
    if_let_condition: $ => seq('let', field('pattern', $._pattern), '=', field('value', $._comparison),
      optional(seq('&&', field('guard', $._expression)))),
    let_condition: $ => seq('let', field('pattern', $._pattern), '=', field('value', $._expression)),

    _expression: $ => choice($._range, $.return_expression, $.break_expression, $.continue_expression),
    ...binaryRules,
    _prefix: $ => choice($.unary_expression, $._postfix, $.try_map_expression),
    unary_expression: $ => seq(
      field('operator', choice('-', '!', '~', 'take', 'mut', 'copy', 'view')),
      field('operand', $._prefix),
    ),
    _postfix: $ => data ? choice($._primary, $.call_expression, $.index_expression, $.field_expression, $.try_expression)
      : choice($._value_path, $._other_postfix),
    call_expression: $ => prec.left(seq(field('function', $._postfix), $.arguments)),
    ...(data ? {} : {
      _other_postfix: $ => choice($._primary, $.call_expression, $.explicit_call, $.index_expression, $.field_expression, $.try_expression),
      _value_path: $ => choice($.identifier, alias('bound', $.identifier), alias($._dotted_value_path, $.field_expression)),
      _dotted_value_path: $ => prec.left(seq(field('object', $._value_path), alias($._projection_dot, '.'), field('field', $._member_name))),
      explicit_call: $ => prec.left(seq(field('function', $._value_path), choice(
        seq(alias($._statement_type_arguments, '::'), '[', nonempty($.type), alias($._call_type_close, ']')),
        seq(alias($._nested_type_arguments, '::'), '[', nonempty($.type), ']'),
      ), $.arguments)),
    }),
    arguments: $ => seq('(', commaList($._argument), ')'),
    _argument: $ => choice($._expression, $.named_argument, $.marked_argument),
    named_argument: $ => seq(field('name', $._member_name), ':', field('value', $._expression)),
    marked_argument: $ => seq(
      field('mode', choice(alias($._bytes_mode, 'bytes'), $.steps_mode)), field('value', $._expression),
    ),
    index_expression: $ => prec.left(seq(
      field('object', $._postfix), '[', field('index', $._expression), ']',
    )),
    field_expression: $ => prec.left(choice(seq(
      field('object', data ? $._postfix : $._other_postfix), alias($._projection_dot, '.'),
      field('field', choice($._member_name, $.tuple_index)),
    ), ...(data ? [] : [seq(field('object', $._value_path), alias($._projection_dot, '.'), field('field', $.tuple_index))]))),
    tuple_index: _ => /[0-9]+/,
    try_expression: $ => prec.left(seq(field('value', $._postfix), '?')),
    try_map_expression: $ => seq(
      field('value', $._postfix), '?=>', field('mapper', choice($.mapper_path, $.mapper_arm)),
    ),
    mapper_path: $ => prec.right(seq($.identifier, repeat(seq('.', $.identifier)))),
    mapper_arm: $ => seq('|', field('pattern', $._pattern_atom), '|', field('value', $._prefix)),

    _primary: $ => choice(
      $._literal, ...(data ? [$.identifier, alias('bound', $.identifier)] : [$.format_literal, $.raw_string_lines]),
      $.parenthesized_expression, $.ascription_expression, $.bytes_expression,
      $.tuple_expression, $.array_expression, $.repeat_array_expression,
      $.block, $.labelled_expression, $._loop, $.if_expression, $.match_expression,
      $.closure, $.region_expression, $.bound_expression,
    ),
    parenthesized_expression: $ => seq('(', $._expression, ')'),
    ascription_expression: $ => seq('(', field('value', $._expression), ':', field('type', $.type), ')'),
    bytes_expression: $ => seq('bytes', '[', field('type', $.type), ']'),
    tuple_expression: $ => seq('(', optional(seq($._expression, ',', commaList($._expression))), ')'),
    array_expression: $ => seq('[', commaList($._expression), ']'),
    repeat_array_expression: $ => seq('[', field('value', $._expression), ';',
      field('count', $.integer_literal), ']'),
    labelled_expression: $ => seq(field('label', $.label), ':', choice($.block, $._loop)),
    _loop: $ => choice($.loop_expression, $.while_expression, $.for_expression),
    loop_expression: $ => seq('loop', optional(field('bound', $.loop_bound)), field('body', $.block)),
    while_expression: $ => seq(
      'while', field('condition', $._condition), optional(field('bound', $.loop_bound)),
      field('body', $.block),
    ),
    loop_bound: $ => choice(seq('limit', field('limit', $._expression)), 'forever'),
    for_expression: $ => seq(
      'for', optional('take'), field('pattern', $._pattern), 'in', field('value', $._expression),
      field('body', $.block),
    ),
    if_expression: $ => prec.right(seq(
      'if', field('condition', choice($._expression, alias($.if_let_condition, $.let_condition))), field('consequence', $.block),
      optional(seq('else', field('alternative', choice($.block, $.if_expression)))),
    )),
    match_expression: $ => seq('match', field('value', $._expression), '{',
      separated($.match_arm, choice(',', $._expression_newline)), '}'),
    match_arm: $ => seq(
      field('pattern', $._pattern), optional(seq('if', field('guard', $._expression))),
      '=>', field('value', $._expression),
    ),
    closure: $ => seq(
      optional('scoped'), 'fn', field('parameters', $.closure_parameters),
      optional($._return_type), optional('waits'), optional('noalloc'), field('body', $.block),
    ),
    closure_parameters: $ => seq('(', commaList($.closure_parameter), ')'),
    closure_parameter: $ => seq(
      optional(choice('take', 'mut', 'bytes')), field('name', choice($.identifier, '_')),
      optional(seq(':', field('type', $.type))),
    ),
    region_expression: $ => seq('region', field('name', $.identifier), field('body', $.block)),
    bound_expression: $ => seq(
      'bound', choice(field('unit', 'bytes'), seq(field('unit', 'steps'), optional('<='))),
      field('limit', $._expression),
      field('body', $.block),
    ),
    return_expression: $ => prec.right(seq('return', optional(choice($._exit_newline, field('value', $._expression))))),
    break_expression: $ => prec.right(seq('break', optional(choice($._exit_newline,
      seq(field('label', $.label), optional(choice($._exit_newline, field('value', $._expression)))),
      field('value', $._expression))))),
    continue_expression: $ => seq('continue', optional(choice($._exit_newline, field('label', $.label)))),

    _pattern: $ => choice($._pattern_atom, $.or_pattern),
    or_pattern: $ => seq($._pattern_atom, repeat1(seq('|', $._pattern_atom))),
    _pattern_atom: $ => choice(
      $.binding_pattern, $.mut_pattern, $.wildcard_pattern, $.literal_pattern, $.range_pattern,
      $.tuple_pattern, $.constructor_pattern,
    ),
    binding_pattern: $ => prec(1, seq(
      optional(seq('take', optional('mut'))), field('name', choice($.identifier, alias('bound', $.identifier))),
    )),
    mut_pattern: $ => seq('mut', field('name', $.identifier)),
    wildcard_pattern: _ => '_',
    literal_pattern: $ => $._scalar,
    range_pattern: $ => seq(field('start', $._scalar), '..=', field('end', $._scalar)),
    tuple_pattern: $ => seq('(', commaList($._pattern), ')'),
    constructor_pattern: $ => prec.right(choice(
      seq(field('name', $.type_path), '(', repeat(seq($.pattern_field, ',')),
        optional(choice($.pattern_field, seq($.rest_pattern, optional(',')))), ')'),
      field('name', $.qualified_constructor),
    )),
    qualified_constructor: $ => seq($.identifier, repeat1(seq('.', $.identifier))),
    pattern_field: $ => seq(optional(seq(field('name', $._member_name), ':')), $._pattern),
    rest_pattern: _ => '..',

    _scalar: $ => choice($._literal, $.negative_integer),
    negative_integer: $ => seq('-', $.integer_literal),
    _literal: $ => choice(
      $.integer_literal, $.float_literal, $.string_literal, $.raw_string_literal,
      $.byte_string_literal, $.raw_byte_string_literal, $.character_literal,
      $.byte_literal, $.boolean_literal,
    ),
    integer_literal: _ => token(seq(
      choice(digits, /0x[0-9a-fA-F](_?[0-9a-fA-F])*/, /0o[0-7](_?[0-7])*/, /0b[01](_?[01])*/),
      optional(/[ui](8|16|32|64)/),
    )),
    float_literal: _ => token(choice(
      seq(digits, '.', digits, optional(/[eE][+-]?[0-9](_?[0-9])*/), optional(/f(32|64)/)),
      seq(digits, /[eE][+-]?[0-9](_?[0-9])*/, optional(/f(32|64)/)),
      seq(digits, /f(32|64)/),
    )),
    string_literal: _ => token(seq('"', stringContents, '"')),
    ...(data ? {} : {
      raw_string_lines: $ => seq($.raw_line, repeat(seq($._raw_line_break, $.raw_line))),
      format_literal: $ => seq(
        $.format_start, $.format_field, repeat(seq($.format_middle, $.format_field)), $.format_end,
      ),
      format_start: _ => token(seq('"', stringContents, '\\(')),
      format_middle: _ => token(seq(')', stringContents, '\\(')),
      format_end: _ => token(seq(')', stringContents, '"')),
      format_field: $ => seq($._expression, optional($.format_spec)),
      format_spec: _ => token(/:((0[0-9]+)?[dxX]|\.[0-9]+f|[<>^][0-9]+)/),
    }),
    byte_string_literal: _ => token(seq('b"', repeat(choice(/[\x20-\x21\x23-\x5b\x5d-\x7e]/, byteEscape)), '"')),
    character_literal: _ => token(seq("'", choice(
      /[^'\\\x00-\x1f\x7f\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]/, stringEscape,
    ), "'")),
    byte_literal: _ => token(seq("b'", choice(/[\x20-\x26\x28-\x5b\x5d-\x7e]/, byteEscape), "'")),
    boolean_literal: _ => choice('true', 'false'),
    identifier: _ => data ? token(excluding(itemWords)) : /([a-zA-Z][a-zA-Z_0-9]*|_[a-zA-Z_0-9]+)/,
    label: _ => /'([a-zA-Z][a-zA-Z_0-9]*|_[a-zA-Z_0-9]+)/,
  },
});
