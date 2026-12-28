<script lang="ts">
	// Готовые наборы сайтов: отмеченные становятся списками, а с экрана списков — ещё и правилом.
	import { Checkbox, Dropdown, Input, type DropdownOption } from '$lib/components/ui';
	import { locale, m } from '$lib/i18n';
	import EditDrawer from '$lib/components/routing/EditDrawer.svelte';
	import type { CoreTunnel, Model, ShoesState, Target } from './api';
	import { CATALOG, coveredBy, isBlocked, type CatalogItem } from './catalog';
	import { newRule, noTarget, twinsOf } from './model';
	import TargetSelect from './TargetSelect.svelte';
	import { viaOptions } from './words';

	interface Props {
		model: Model;
		state: ShoesState | null;
		tunnels: CoreTunnel[] | null;
		/** Идёт сохранение: черновик правок не принимает. */
		busy?: boolean;
		/** Только списки: направление уже есть у правила, из которого пришли. */
		listsOnly?: boolean;
		touched?: boolean;
		ondone: (ids: string[], target: Target, via: string | null) => void;
		onclose: () => void;
	}

	let { model, state: s, tunnels, busy = false, listsOnly = false, touched = $bindable(false), ondone, onclose }: Props = $props();

	const CATEGORIES: Record<CatalogItem['category'], () => string> = {
		social: m.m_shoes_sets_social,
		media: m.m_shoes_sets_media,
		ai: m.m_shoes_sets_ai,
		developer: m.m_shoes_sets_developer,
		cloud: m.m_shoes_sets_cloud,
		gaming: m.m_shoes_sets_gaming,
		restricted: m.m_shoes_sets_restricted,
		ads: m.m_shoes_sets_ads,
	};

	let search = $state('');
	let ticked = $state.raw<string[]>([]);
	let target = $state.raw<Target>(newRule().target);
	let via = $state<string | null>(null);

	const nameOf = (x: CatalogItem) => x.name[locale.current];
	const chosen = $derived(ticked.filter((id) => !coveredBy(id, ticked)));
	// Блокируемому направление не нужно.
	const directed = $derived(!listsOnly && chosen.some((id) => !isBlocked(id)));
	const there = (x: CatalogItem) => twinsOf(model, x.url, 'srs').length > 0;
	// У известного списка туннель свой: этот к нему не относится.
	const fresh = $derived(CATALOG.some((x) => chosen.includes(x.id) && !there(x)));
	const missing = $derived(directed && noTarget(target));

	const groups = $derived.by(() => {
		const word = search.trim().toLowerCase();
		const fits = (x: CatalogItem) => [x.name.ru, x.name.en, x.id].some((v) => v.toLowerCase().includes(word));
		return (Object.keys(CATEGORIES) as CatalogItem['category'][])
			.map((category) => ({ category, items: CATALOG.filter((x) => x.category === category && fits(x)) }))
			.filter((g) => g.items.length > 0);
	});

	const vias = $derived<DropdownOption[]>(viaOptions(model, s, tunnels, via));

	const typed = $derived(ticked.length > 0 || via !== null || !noTarget(target));
	$effect(() => {
		touched = typed;
	});

	function noteOf(x: CatalogItem): string {
		const whole = coveredBy(x.id, ticked);
		if (whole) return m.m_shoes_sets_covered({ title: nameOf(whole) });
		// В правиле, из которого пришли, направление своё.
		const notice = listsOnly && x.block ? undefined : x.notice?.[locale.current];
		return [notice, there(x) ? m.m_shoes_sets_there() : ''].filter(Boolean).join('. ');
	}
</script>

<EditDrawer
	title={m.m_shoes_sets_title()}
	doneLabel={m.common_add()}
	ready={!busy && chosen.length > 0 && !missing}
	touched={typed}
	ondone={() => ondone(chosen, target, via)}
	{onclose}
	{note}
>
	<Input type="search" ariaLabel={m.m_shoes_sets_search()} placeholder={m.m_shoes_sets_search()} value={search} oninput={(v) => (search = v)} autofocus fullWidth />
	{#each groups as { category, items } (category)}
		<div role="group" aria-labelledby="sets-{category}">
			<h3 id="sets-{category}">{CATEGORIES[category]()}</h3>
			{#each items as x (x.id)}
				{@const covered = coveredBy(x.id, ticked) !== undefined}
				{#snippet about()}{noteOf(x)}{/snippet}
				<Checkbox
					label={nameOf(x)}
					checked={covered || ticked.includes(x.id)}
					disabled={covered}
					note={noteOf(x) ? about : undefined}
					onchange={(on) => (ticked = on ? [...ticked, x.id] : ticked.filter((id) => id !== x.id))}
				/>
			{/each}
		</div>
	{:else}
		<p>{m.common_nothing_found()}</p>
	{/each}
</EditDrawer>

{#snippet note()}
	{#if directed || fresh}
		<div class="where">
			{#if directed}
				<TargetSelect label={m.m_shoes_rule_target()} {target} {model} state={s} {tunnels} onchange={(t) => (target = t)} />
			{/if}
			{#if fresh}
				<Dropdown label={m.m_shoes_list_via()} value={via ?? ''} options={vias} onchange={(v) => (via = v || null)} fullWidth />
			{/if}
		</div>
	{/if}
{/snippet}

<style>
	h3 {
		margin: 6px 0 4px;
		font-size: 15px;
		font-weight: 500;
	}

	p {
		margin: 0;
		color: var(--color-text-secondary);
	}

	.where {
		display: flex;
		flex-direction: column;
		gap: 14px;
		padding: 8px 0 10px;
	}
</style>
