; Strings that hold text of another language, where the code says which (decision-61). WIT and
; WAT are coloured by the plugin xmide-wasm; without it these are strings like any other. One
; with escapes in it is left as it is: its text is not all there to read.

; wit_bindgen::generate!({ inline: "..." }) and wasmtime::component::bindgen!({ inline: "..." }),
; also by their short names.
((macro_invocation
  macro: [
    (identifier) @_macro
    (scoped_identifier name: (identifier) @_macro)
  ]
  (token_tree
    (token_tree
      (identifier) @_key
      .
      [
        (string_literal . (string_content) @injection.content .)
        (raw_string_literal (string_content) @injection.content)
      ])))
 (#any-of? @_macro "generate" "bindgen")
 (#eq? @_key "inline")
 (#set! injection.language "wit"))

; wat::parse_str("...")
((call_expression
  function: (scoped_identifier
    path: (identifier) @_crate
    name: (identifier) @_function)
  arguments: (arguments
    .
    [
      (string_literal . (string_content) @injection.content .)
      (raw_string_literal (string_content) @injection.content)
    ]))
 (#eq? @_crate "wat")
 (#eq? @_function "parse_str")
 (#set! injection.language "wat"))
