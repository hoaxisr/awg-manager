<!-- Подбор способа для сайта: идёт в `fircd` и без открытого окна. -->
<script lang="ts">
	import { get } from 'svelte/store';
	import { Button, Input, SegmentedControl, SideDrawer } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import CheckProgress from './CheckProgress.svelte';
	import type { CheckStore } from './checkStore.svelte';
	import type { Find, SearchSet, Strategy } from './desyncTypes';
	import { familiesOf, picked } from './findRows';
	import PickRow from './PickRow.svelte';
	import { remembered } from './remembered';
	import { namesFit, overRoom, roomOf, siteOf } from './strategyInput';
	import { partWords, wayName } from './strategyWords';

	interface Props {
		store: CheckStore;
		/** Свои — сколько ещё поместится. */
		strategies: Strategy[];
		tunnel?: string;
		onadded: () => void;
		onclose: () => void;
	}

	let { store, strategies, tunnel, onadded, onclose }: Props = $props();

	// Открытое окно показывает итог: пометка на странице о нём больше не нужна.
	$effect(() => store.see());

	const SETS: { value: SearchSet; label: string; about: () => string }[] = [
		{ value: 'quick', label: m.m_firc_set_quick(), about: m.m_firc_set_quick_about },
		{ value: 'full', label: m.m_firc_set_full(), about: m.m_firc_set_full_about },
		{ value: 'quic', label: 'QUIC', about: m.m_firc_set_quic_about },
	];

	const savedSite = remembered('find.site', 'youtube.com');
	let site = $state(get(savedSite));
	let set = $state<SearchSet>('quick');
	let marks = $state<Record<string, boolean>>({});
	let names = $state<Record<string, string>>({});
	let unfolded = $state<number[]>([]);

	const host = $derived(siteOf(site));
	const families = $derived(familiesOf(store.finds?.found ?? []));
	const auto = $derived(picked(families));
	const isOn = (f: Find) => !f.same && (marks[f.text] ?? auto.has(f.text));
	const nameOf = (f: Find) => names[f.text] ?? f.name;
	const chosen = $derived(families.flatMap((f) => f.rows).filter(isOn));
	const over = $derived(overRoom(chosen.length, store.finds?.set === 'quic' ? chosen.length : 0, roomOf(strategies)));
	/** Пока идёт, `fircd` дописывает найденное: сохранять — после остановки. */
	const ready = $derived(!store.running && chosen.length > 0 && !over && namesFit(chosen.map(nameOf)) && store.pending.size === 0);

	function begin() {
		savedSite.set(site);
		void store.begin({ tunnel, sites: [host], find: set });
	}

	async function add() {
		if (!(await store.add(chosen.map((f) => ({ name: nameOf(f), text: f.text }))))) return;
		onadded();
		onclose();
	}
</script>

<SideDrawer open title={m.m_firc_find_open()} width={720} onClose={onclose}>
	<Input label={m.m_firc_find_site()} value={site} oninput={(v) => (site = v)} error={host ? undefined : m.m_firc_find_site_bad()} spellcheck={false} fullWidth />
	<div class="set">
		<SegmentedControl ariaLabel={m.m_firc_find_how()} options={SETS} value={set} onchange={(v) => (set = v)} />
		<span class="kv-muted">{SETS.find((s) => s.value === set)!.about()}</span>
	</div>
	<div class="kv-actions">
		<Button size="md" disabled={!host || store.running || store.pending.size > 0} onclick={begin}>
			{m.m_firc_find_start()}
		</Button>
	</div>
	<CheckProgress {store} mode="find" />

	{#if store.finds?.set}
		<p class="kv-muted">{m.m_firc_find_result({ site: store.finds.site, count: store.finds.found.length })}</p>
		{#each families as { family, rows } (family)}
			{#each unfolded.includes(family) ? rows : rows.slice(0, 1) as f (f.text)}
				<PickRow
					label={f.name || (f.same ? wayName(f.same) : partWords(f.parts))}
					checked={isOn(f)}
					disabled={!!f.same}
					name={f.same ? undefined : nameOf(f)}
					words={partWords(f.parts)}
					meta={m.m_firc_find_score({ opened: f.opened, tried: f.tried, ms: f.ms })}
					oncheck={(on) => (marks[f.text] = on)}
					onname={(name) => (names[f.text] = name)}
				>
					{#if f.same}<small class="kv-muted">{m.m_firc_found_known({ name: wayName(f.same) })}</small>{/if}
				</PickRow>
			{/each}
			{#if rows.length > 1}
				<Button variant="link" ariaExpanded={unfolded.includes(family)} onclick={() => (unfolded = unfolded.includes(family) ? unfolded.filter((x) => x !== family) : [...unfolded, family])}>
					{unfolded.includes(family) ? m.m_firc_show_less() : m.m_firc_find_alike({ count: rows.length - 1 })}
				</Button>
			{/if}
		{/each}
	{/if}

	{#snippet footer()}
		{#if over}<p class="kv-muted" role="status">{m.m_firc_over_room({ count: over })}</p>{/if}
		<div class="kv-actions">
			<Button size="md" variant="primary" disabled={!ready} onclick={() => void add()}>{m.m_firc_add_chosen({ count: chosen.length })}</Button>
			<Button size="md" onclick={onclose}>{m.common_close()}</Button>
		</div>
	{/snippet}
</SideDrawer>

<style>
	.set {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 12px;
		margin-top: 14px;
	}
</style>
