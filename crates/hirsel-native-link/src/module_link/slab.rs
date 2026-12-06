//! A development program's link for a slab host (Gavel CS-3). It is the same link
//! with its host import policy ([`Imports::Host`]).
use super::*;

/// Link a development program's objects into a slab image whose entry is the
/// generated `main`. Every name no object defines is a host import, which the slab
/// host resolves against its own symbols at load. `launch` is the program's launch
/// section, which its launcher reads before the host runs. Its symbols name no
/// definitions; the caller knows which link name is which instance.
pub fn link_slab(
    target: hirsel_core_layout::Target,
    objects: &[Arc<LinkMember>],
    launch: Vec<u8>,
) -> Result<hirsel_mod::slab::Image, String> {
    let zero = ContentHash([0; 32]);
    let header = Header {
        target,
        backend: hirsel_mod::Backend::Cranelift,
        policy: 0,
        abi: zero,
        compiler: zero,
        coreir: zero,
        text_align: 0,
        data_align: 0,
        density: hirsel_mod::Density::Packed,
    };
    let root = Root {
        role: hirsel_mod::EntryRole::Program,
        identity: Some(zero),
        symbol: "main",
        descriptor: None,
        signature: zero,
        waits: false,
    };
    let Linked {
        image,
        hosts,
        words,
    } = link_core(
        header,
        objects,
        &[root],
        Vec::new(),
        None,
        None,
        Imports::Host,
    )?;
    Ok(hirsel_mod::slab::Image {
        target,
        text_align: image.header.text_align,
        data_align: image.header.data_align,
        entry: image.entries[0].text,
        text: image.text.into_owned(),
        data: image.data,
        imports: hosts,
        words,
        text_fixups: image.text_fixups,
        data_fixups: image.data_fixups,
        launch,
        symbols: image
            .spans
            .iter()
            .zip(image.names)
            .map(|(span, name)| hirsel_mod::slab::Symbol {
                start: span.start,
                len: span.length,
                name,
                definition: String::new(),
            })
            .collect(),
    })
}
