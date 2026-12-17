//! Rewrites tonic-build output to name `tonic` through
//! `::rust_grpc_lib::__private`, because tonic-build has no option to change
//! that prefix. The pass also adds wire method metadata.

use std::{
    borrow::Cow,
    fs::{self, File},
    io::{self, BufRead, BufReader, BufWriter, Write},
    path::Path,
    sync::LazyLock,
};

use regex::Regex;

use super::proto_rs::package_to_file_stem;

#[cfg(test)]
mod tests;

// A `tonic::` that starts a path. Group 1 is the line start or the character
// before `tonic`, which must not continue an identifier (`my_tonic::`; `\w` is
// Unicode-aware, so `étonic::` counts too; `tonic_prost::` never matches since
// `::` must follow `tonic` directly) or a path (`::tonic::`, `a::tonic::`), and
// must not make it a method call (`x.tonic::<T>()`) or a raw identifier
// (`r#tonic::`). The regex crate has no look-behind, so that character is
// matched and put back.
static TONIC_PATH_START: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(^|[^\w:.#])tonic::").expect("the tonic path pattern is valid"));

// Where `tonic` lives from a consumer's point of view: `rust-grpc-lib`
// re-exports it under `__private`.
const REPLACEMENT: &str = "${1}::rust_grpc_lib::__private::tonic::";
const WIRE_METHODS_IMPL: &str = "    impl<T> ::rust_grpc_lib::__private::WireMethods for ";

// The start of an impl declaration whose generics are `<T>`, as `impl<T>`
// followed by the first word of the declaration. Matching is done on the
// declaration with all whitespace removed (see `compact_declaration`), so
// formatters may break or indent it however they like.
const NAMED_SERVICE_IMPL_COMPACT: &str =
    "impl<T>::rust_grpc_lib::__private::tonic::server::NamedServicefor";
const WIRE_METHODS_IMPL_COMPACT: &str = "impl<T>::rust_grpc_lib::__private::WireMethodsfor";

/// Qualifies each path-start `tonic::`; already-qualified paths, other
/// identifiers, method calls and raw identifiers are left alone, so it is
/// idempotent. Comment lines are unchanged; a `tonic::` inside a string
/// literal is rewritten (tonic-build writes none).
pub(super) fn qualify_tonic_paths(line: &str) -> Cow<'_, str> {
    if line.trim_start().starts_with("//") {
        return Cow::Borrowed(line);
    }
    TONIC_PATH_START.replace_all(line, REPLACEMENT)
}

/// Rewrites only the files for `packages` and `google.protobuf.rs` if present.
/// Errors name the offending file.
pub(super) fn rewrite_generated_files(out_dir: &Path, packages: &[String]) -> Result<(), String> {
    for package in packages {
        let path = out_dir.join(format!("{}.rs", package_to_file_stem(package)));
        rewrite_file(&path).map_err(|e| describe(&path, &e))?;
    }

    // Written only when some bundled proto imports a well-known type, so it
    // may be absent. Treating it like every other generated file keeps the
    // contract simple.
    let well_known = out_dir.join("google.protobuf.rs");
    if well_known.exists() {
        rewrite_file(&well_known).map_err(|e| describe(&well_known, &e))?;
    }
    Ok(())
}

// Rewrites one file through a temporary sibling file, which then replaces the
// original, so a failure part-way leaves the original intact. Lines keep their
// original line endings.
fn rewrite_file(path: &Path) -> io::Result<()> {
    let mut reader = BufReader::new(File::open(path)?);

    let mut temp_name = path.as_os_str().to_owned();
    temp_name.push(".tmp");
    let temp_path = Path::new(&temp_name);
    let mut writer = BufWriter::new(File::create(temp_path)?);

    let mut line = String::new();
    let mut server_wire_methods: Option<Vec<String>> = None;
    // Lines of an `impl<T>` declaration that is still being read. A formatter
    // may break the declaration over several lines, so it is held back until
    // its opening brace and judged as a whole.
    let mut pending_impl: Vec<String> = Vec::new();
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        let qualified = qualify_tonic_paths(&line);
        let text = qualified.trim_end_matches(['\r', '\n']);
        if !pending_impl.is_empty() {
            let complete = ends_declaration(text);
            pending_impl.push(qualified.into_owned());
            if complete {
                finish_impl(&mut writer, &mut pending_impl, &mut server_wire_methods)?;
            }
            continue;
        }
        // tonic-build emits unindented module boundaries. On a repeat pass,
        // our WireMethods impl appears before the NamedService anchor.
        if text.starts_with("pub mod ") {
            server_wire_methods = text.ends_with("_server {").then(Vec::new);
        } else if text == "}" {
            server_wire_methods = None;
        } else if server_wire_methods.is_some() {
            if let Some(wire_method) = text
                .trim_start()
                .strip_prefix("\"/")
                .and_then(|arm| arm.strip_suffix("\" => {"))
            {
                if let Some(wire_methods) = server_wire_methods.as_mut() {
                    wire_methods.push(wire_method.to_owned());
                }
            } else if text.trim_start().starts_with("impl<T>") {
                let complete = ends_declaration(text);
                pending_impl.push(qualified.into_owned());
                if complete {
                    finish_impl(&mut writer, &mut pending_impl, &mut server_wire_methods)?;
                }
                continue;
            }
        }
        writer.write_all(qualified.as_bytes())?;
    }
    // A declaration cut off by the end of the file is not ours to judge.
    for held in pending_impl.drain(..) {
        writer.write_all(held.as_bytes())?;
    }
    writer.flush()?;

    // Must drop so it releases its reference to the tmp file.
    drop(writer);

    fs::rename(temp_path, path)
}

// Whether this line finishes an impl declaration: it opens the body (or, for
// something that is not a declaration after all, ends a statement).
fn ends_declaration(text: &str) -> bool {
    text.contains(['{', ';'])
}

// Writes out a complete `impl<T>` declaration. When it is the NamedService
// impl of a server module, the WireMethods impl is written first; when it is
// our own WireMethods impl (a repeat pass), the module is done.
fn finish_impl(
    writer: &mut impl Write,
    pending_impl: &mut Vec<String>,
    server_wire_methods: &mut Option<Vec<String>>,
) -> io::Result<()> {
    let compact = compact_declaration(&pending_impl.concat());
    if compact.starts_with(WIRE_METHODS_IMPL_COMPACT) {
        *server_wire_methods = None;
    } else if let (Some(server_type), Some(wire_methods)) = (
        named_service_server_type(&compact),
        server_wire_methods.as_ref(),
    ) {
        let first = &pending_impl[0];
        let line_ending = &first[first.trim_end_matches(['\r', '\n']).len()..];
        write_wire_methods_impl(writer, server_type, wire_methods, line_ending)?;
        *server_wire_methods = None;
    }
    for held in pending_impl.drain(..) {
        writer.write_all(held.as_bytes())?;
    }
    Ok(())
}

// The declaration with all whitespace removed, so that line breaks and
// indentation chosen by a formatter do not matter.
fn compact_declaration(declaration: &str) -> String {
    declaration.split_whitespace().collect()
}

// The server type of a compacted `impl<T> NamedService for Type<T> {`.
fn named_service_server_type(compact: &str) -> Option<&str> {
    compact
        .strip_prefix(NAMED_SERVICE_IMPL_COMPACT)?
        .strip_suffix("<T>{")
}

fn write_wire_methods_impl(
    writer: &mut impl Write,
    server_type: &str,
    wire_methods: &[String],
    line_ending: &str,
) -> io::Result<()> {
    write!(
        writer,
        "{WIRE_METHODS_IMPL}{server_type}<T> {{{line_ending}"
    )?;
    write!(
        writer,
        "        const WIRE_METHODS: &'static [&'static str] = &["
    )?;
    if !wire_methods.is_empty() {
        write!(writer, "{line_ending}")?;
        for wire_method in wire_methods {
            write!(writer, "            \"{wire_method}\",{line_ending}")?;
        }
        write!(writer, "        ")?;
    }
    write!(writer, "];{line_ending}    }}{line_ending}")
}

fn describe(path: &Path, error: &io::Error) -> String {
    format!(
        "Error rewriting generated file \"{}\": {error}",
        path.display()
    )
}
