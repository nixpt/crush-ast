use anyhow::Result;
use swc_common::sync::Lrc;
use swc_common::{FileName, SourceFile, SourceMap, Spanned};
use swc_ecma_ast::{Module, ModuleItem};
use swc_ecma_parser::error::Error;
use swc_ecma_parser::{EsSyntax, Parser, StringInput, Syntax, TsSyntax};

/// Parse `source` as node would load a file with this extension. A syntax error
/// swc finds is an error here, with its line and column. (swc's parser doesn't
/// look for redeclarations.)
///
/// A file is an ES module when it parses as one. Otherwise it may still be a
/// CommonJS script, which allows what a module forbids (a top-level `return`,
/// sloppy-mode names and octal literals); `.mjs` / `.mts` files are always
/// modules.
pub fn parse(source: &str, ext: &str) -> Result<Module> {
    let is_tsx = ext == "tsx";
    let is_ts = ext == "ts" || ext == "tsx" || ext == "mts" || ext == "cts";
    let is_jsx = ext == "jsx" || ext == "tsx";

    let syntax = if is_ts {
        Syntax::Typescript(TsSyntax {
            tsx: is_tsx,
            decorators: true,
            dts: false,
            no_early_errors: false,
            disallow_ambiguous_jsx_like: false,
        })
    } else {
        Syntax::Es(EsSyntax {
            jsx: is_jsx,
            // Parsed so that the lowering can refuse it by name.
            explicit_resource_management: true,
            ..Default::default()
        })
    };

    let cm = SourceMap::default();
    let fm = cm.new_source_file(
        FileName::Custom(format!("input.{}", ext)).into(),
        source.to_string(),
    );

    let error = match parse_as(&fm, syntax, |p| p.parse_module()) {
        Ok(module) => return Ok(module),
        Err(e) => e,
    };
    if ext != "mjs"
        && ext != "mts"
        && let Ok(script) = parse_as(&fm, syntax, |p| p.parse_commonjs())
    {
        return Ok(Module {
            span: script.span,
            body: script.body.into_iter().map(ModuleItem::Stmt).collect(),
            shebang: script.shebang,
        });
    }
    let at = cm.lookup_char_pos(error.span().lo);
    let typescript = Syntax::Typescript(TsSyntax {
        tsx: is_jsx,
        ..Default::default()
    });
    let hint = if !is_ts && parse_as(&fm, typescript, |p| p.parse_module()).is_ok() {
        format!(
            "; if this is TypeScript, name the file `.ts{}`",
            if is_jsx { "x" } else { "" }
        )
    } else {
        String::new()
    };
    Err(anyhow::anyhow!(
        "syntax error: {} (line {}, column {}){hint}",
        error.kind().msg(),
        at.line,
        at.col.0 + 1,
    ))
}

type SwcParser<'a> = Parser<swc_ecma_parser::Lexer<'a>>;

/// One parse, or its first syntax error. swc recovers from many errors: it
/// returns a tree and keeps the error aside (`take_errors`). That tree is a
/// guess, so an error it recovered from is still an error.
fn parse_as<T>(
    fm: &Lrc<SourceFile>,
    syntax: Syntax,
    run: impl FnOnce(&mut SwcParser<'_>) -> std::result::Result<T, Error>,
) -> std::result::Result<T, Error> {
    let mut parser = Parser::new(syntax, StringInput::from(&**fm), None);
    let parsed = run(&mut parser);
    let mut errors = parser.take_errors();
    let tree = match parsed {
        Ok(tree) => Some(tree),
        Err(e) => {
            errors.push(e);
            None
        }
    };
    match (errors.into_iter().min_by_key(|e| e.span().lo), tree) {
        (None, Some(tree)) => Ok(tree),
        (Some(e), _) => Err(e),
        (None, None) => unreachable!("a failed parse has an error"),
    }
}
