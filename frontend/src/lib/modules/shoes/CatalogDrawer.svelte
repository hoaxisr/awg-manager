<!-- Готовые наборы сайтов: отмеченные становятся списками, а с экрана списков — ещё и правилом. -->
<script lang="ts">
	import { Dropdown, type DropdownOption } from '$lib/components/ui';
	import { locale, m } from '$lib/i18n';
	import EditDrawer from '$lib/components/routing/EditDrawer.svelte';
	import SetPicker from '$lib/components/routing/sets/SetPicker.svelte';
	import { coveredBy, setById, type ReadySet } from '$lib/components/routing/sets/sets';
	import type { CoreTunnel, Model, ShoesState, Target } from './api';
	import { listOfSet } from './catalog';
	import { newRule, noTarget } from './model';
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
		/** Уже отмеченное в этом правиле. */
		taken?: string[];
		touched?: boolean;
		ondone: (ids: string[], target: Target, via: string | null) => void;
		onclose: () => void;
		/** Окно новой группы поверх этого; созданная выбирается направлением. */
		onnewgroup: (added: (tag: string) => void) => void;
	}

	let { model, state: s, tunnels, busy = false, listsOnly = false, taken, touched = $bindable(false), ondone, onclose, onnewgroup }: Props = $props();

	let ticked = $state.raw<string[]>([]);
	let target = $state.raw<Target>(newRule().target);
	let via = $state<string | null>(null);

	const chosen = $derived(ticked.filter((id) => !coveredBy(id, ticked)));
	// Блокируемому направление не нужно.
	const directed = $derived(!listsOnly && chosen.some((id) => !setById(id)?.block));
	const there = (url: string) => listOfSet(model, url) !== undefined;
	// У известного списка туннель свой: этот к нему не относится.
	const fresh = $derived(chosen.some((id) => !there(setById(id)!.url)));
	const missing = $derived(directed && noTarget(target));

	const vias = $derived<DropdownOption[]>(viaOptions(model, s, tunnels, via));

	const typed = $derived(ticked.length > 0 || via !== null || !noTarget(target));
	$effect(() => {
		touched = typed;
	});

	// В правиле, из которого пришли, направление своё.
	const noticeOf = (x: ReadySet) => (x.block ? (listsOnly ? undefined : m.m_shoes_sets_block()) : x.notice?.[locale.current]);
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
	<SetPicker chosen={ticked} onchange={(ids) => (ticked = ids)} searchLabel={m.m_shoes_sets_search()} {there} {noticeOf} {taken} />
</EditDrawer>

{#snippet note()}
	{#if directed || fresh}
		<div class="where">
			{#if directed}
				<TargetSelect label={m.m_shoes_rule_target()} {target} {model} state={s} {tunnels} onchange={(t) => (target = t)} onnewgroup={() => onnewgroup((group) => (target = { group }))} />
			{/if}
			{#if fresh}
				<Dropdown label={m.m_shoes_list_via()} value={via ?? ''} options={vias} onchange={(v) => (via = v || null)} fullWidth />
			{/if}
		</div>
	{/if}
{/snippet}

<style>
	.where {
		display: flex;
		flex-direction: column;
		gap: 14px;
		padding: 8px 0 10px;
	}
</style>
