//! A virtual Clock keeps one tape identity for each successful construction.
use super::*;
use hirsel_rt_host::host_file::Registry;

pub(super) use format::ClockHome as Home;

#[derive(Clone, Copy)]
pub(super) struct Binding {
    pub ordinal: usize,
    pub word: u64,
}

#[expect(clippy::expect_used, reason = "tape object ordinals fit u32")]
pub(crate) fn created(registry: &mut Registry, word: u64, (provider, generation): (Provider, u64)) {
    let Some(group) = tasks::current_group() else {
        return;
    };
    let ordinal = group.with(|live| {
        let ordinal = live.unit_object() as usize;
        let home = Home {
            stream: units::stream(live),
            ordinal: u32::try_from(ordinal).expect("tape object ordinal"),
        };
        let source = Inner {
            provider,
            handle: generation,
        };
        let recorded_source = (live.side.mode() == Mode::Record).then_some(source);
        bind(live, home, Binding { ordinal, word }, recorded_source);
        live.takes.local_clock_sources.insert(ordinal, source);
        live.takes
            .clock_hands
            .insert((provider.state.addr(), generation), ordinal);
        ordinal
    });
    if let Some(ordinal) = ordinal {
        registry.designate_in_unit(
            word,
            &group.cell().provider,
            handle(group.generation, ordinal),
        );
    }
}

pub(crate) fn idle_source(provider: Provider, generation: u64) -> (Provider, u64) {
    let Some(group) = tasks::current_group() else {
        return (provider, generation);
    };
    let ordinal = group.with(|live| {
        live.takes
            .clock_hands
            .get(&(provider.state.addr(), generation))
            .copied()
    });
    ordinal.flatten().map_or((provider, generation), |ordinal| {
        (group.cell().provider, handle(group.generation, ordinal))
    })
}

/// A recomputed served operation can use a clock created in this Unit.
/// Its hand's advances are also local, so the real arm can be recomputed.
pub(crate) fn local_source(provider: &Provider, handle: u64) -> Option<(Provider, u64)> {
    let group = tasks::provider_group()?;
    if provider.state != group.cell().provider.state
        || generation_of(handle) != group.generation
        || !dispatch::owns(provider)
    {
        return None;
    }
    group
        .with(|live| {
            live.takes
                .local_clock_sources
                .get(&ordinal_of(handle))
                .map(|source| (source.provider, source.handle))
        })
        .flatten()
}

/// The ordinal slot has been reserved in this Unit. Recording routes it to
/// the live clock, and replay leaves it with only the tape provider.
pub(super) fn bind(live: &mut Live, home: Home, binding: Binding, source: Option<Inner>) {
    live.objects[binding.ordinal - 1].inner = source;
    live.grants.insert(
        binding.ordinal,
        units::item_grants::CrossGrant::VirtualClock(home),
    );
    live.takes.virtual_clocks.insert(home, binding);
}
