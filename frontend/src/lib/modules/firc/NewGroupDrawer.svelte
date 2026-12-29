<!-- «Новая группа»: что в неё входит, куда направить и где встать в списке. -->
<script lang="ts">
	import EditDrawer from '$lib/components/routing/EditDrawer.svelte';
	import Notice from '$lib/components/routing/Notice.svelte';
	import { Button, Dropdown, Input } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { Request } from '$lib/utils/request.svelte';
	import { errorView } from './errors';
	import { MAX_LISTS } from './groupProblems';
	import type { GroupsStore } from './groups.svelte';
	import { postGroup } from './groupsApi';
	import type { GroupList, Rule } from './groupTypes';
	import ListPicker from './ListPicker.svelte';
	import RuleLinesFields from './RuleLinesFields.svelte';
	import { titleFor } from './services';
	import { simpleTargets } from './targetChoice';

	interface Props {
		store: GroupsStore;
		/** `stuck` — группа создана, а на выбранное место не встала. */
		ondone: (stuck: boolean) => void;
		onclose: () => void;
	}

	let { store, ondone, onclose }: Props = $props();

	let chosen = $state.raw<string[]>([]);
	let lists = $state.raw<GroupList[]>([]);
	let urlReady = $state(true);
	let listed = $state(false);
	let byHand = $state(false);
	let text = $state('');
	let rules = $state.raw<Rule[]>([]);
	/** `null` — названия не трогали: оно из выбранного. */
	let typed = $state<string | null>(null);
	let picked = $state<string | null>(null);
	let place = $state<'first' | 'last'>('first');

	const targets = $derived(simpleTargets(store));
	const target = $derived(picked ?? String(targets[0].value));
	const name = $derived(typed ?? (chosen.length ? titleFor(chosen) : ''));
	const draft = $derived({ id: '', name, interface: target, enable: true });
	const tooMany = $derived(lists.length > MAX_LISTS);

	const create = new Request();
	const refusal = $derived(create.error === null ? null : errorView(create.error));
	const ready = $derived(!create.busy && urlReady && !tooMany && name.trim() !== '' && lists.length + rules.length > 0);

	async function save() {
		let id = '';
		const done = await create.run(async () => {
			id = (await postGroup({ name: name.trim(), interface: target, enable: true, lists, rules })).id;
		});
		if (!done) return;
		await store.load();
		// Новую `fircd` ставит в конец: место — отдельной записью всего порядка.
		if (place === 'first' && (store.groups?.length ?? 0) > 1) await store.move(id, 0);
		ondone(place === 'first' && store.groups?.[0]?.id !== id);
	}
</script>

<EditDrawer
	title={m.m_firc_new_title()}
	{ready}
	touched={listed || text.trim() !== '' || typed !== null}
	doneLabel={m.m_firc_new_create()}
	ondone={() => void save()}
	{onclose}
	note={refusal || tooMany ? problem : undefined}
>
	<ListPicker bind:chosen bind:lists bind:ready={urlReady} bind:touched={listed}>
		{#snippet links()}
			{#if !byHand}<Button variant="link" onclick={() => (byHand = true)}>{m.m_firc_card_rules()}</Button>{/if}
		{/snippet}
	</ListPicker>
	{#if byHand}
		<RuleLinesFields group={draft} bind:text bind:rules />
	{/if}
	<Input label={m.m_firc_new_name()} value={name} oninput={(v) => (typed = v)} fullWidth />
	<Dropdown label={m.m_firc_card_target()} value={target} options={targets} onchange={(v) => (picked = String(v))} fullWidth />
	<Dropdown
		label={m.m_firc_new_place()}
		value={place}
		options={[
			{ value: 'first', label: m.m_firc_new_first() },
			{ value: 'last', label: m.m_firc_new_last() },
		]}
		hint={m.m_firc_new_place_hint()}
		onchange={(v) => (place = v)}
		fullWidth
	/>
</EditDrawer>

{#snippet problem()}
	{#if tooMany}<Notice tone="warn">{m.m_firc_problem_lists({ max: MAX_LISTS })}</Notice>{/if}
	{#if refusal}<Notice tone="error" details={refusal.details}>{refusal.text}</Notice>{/if}
{/snippet}
