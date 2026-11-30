//! The short source hashes coverage records (docs/coverage.md, "The site
//! map").

use hirsel_core_driver::CheckProduct;
use hirsel_core_ids::DefPath;
use hirsel_core_syntax::Item;
use sha2::{Digest, Sha256};
use std::fmt::Write as _;

fn source_item<'a>(
    product: &'a CheckProduct,
    header: &hirsel_core_driver::Header,
) -> Option<Item<'a>> {
    let (_, source, item) = header.anchor;
    let file = product.files.iter().find(|file| file.file == source)?;
    Some(file.syntax.item(item as usize))
}

/// An item's source text with its `///` doc comments removed, so a doc edit
/// changes no `src`.
fn without_docs(item: &Item<'_>) -> String {
    let text = item.source_text();
    let mut from = 0;
    let mut content = String::with_capacity(text.len());
    for token in &item.tree.tokens[item.range.tokens.start as usize..item.range.tokens.end as usize]
    {
        if !token.kind.is_trivia()
            || token.span.start < item.file_offset
            || token.span.end > item.range.end
        {
            continue;
        }
        let start = (token.span.start - item.file_offset) as usize;
        let end = (token.span.end - item.file_offset) as usize;
        if text[start..end].starts_with("///") {
            content.push_str(&text[from..start]);
            from = end;
        }
    }
    content.push_str(&text[from..]);
    content
}

/// A source function's `src` (docs/coverage.md, "The site map"): the short
/// hash of its source without doc comments, framed by its length.
pub(crate) fn function_src(product: &CheckProduct, path: &DefPath) -> Option<String> {
    let header = product.source_header_row(product.source_header_id(path)?)?;
    let mut src = Sha256::new();
    part(
        &mut src,
        without_docs(&source_item(product, header)?).as_bytes(),
    );
    Some(short(src.finalize().as_ref()))
}

pub(crate) fn part(hash: &mut Sha256, bytes: &[u8]) {
    hash.update((bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
}

pub(crate) fn short(hash: &[u8]) -> String {
    let mut text = String::with_capacity(16);
    for byte in &hash[..8] {
        write!(&mut text, "{byte:02x}").unwrap();
    }
    text
}
