<!-- «Добавить список», а с `list` — как часто его обновлять и через что скачивать. -->
<script lang="ts">
	import { untrack } from 'svelte';
	import EditDrawer from '$lib/components/routing/EditDrawer.svelte';
	import { Dropdown } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { formatDuration } from '$lib/utils/format';
	import type { Group, GroupList } from './groupTypes';
	import ListPicker from './ListPicker.svelte';
	import ListsExcess from './ListsExcess.svelte';
	import { listTitle } from './listRows';
	import { kindOf } from './targetChoice';
	import { ifaceName, type TargetContext } from './targets';

	interface Props {
		group: Group;
		/** Правка этого списка. */
		list?: GroupList;
		/** Туннели и интерфейсы, через которые можно скачивать. */
		names: TargetContext;
		ondone: (lists: GroupList[]) => void;
		onclose: () => void;
	}

	let { group, list, names, ondone, onclose }: Props = $props();

	const start = untrack(() => list);
	let interval = $state(String(start?.interval ?? 0));
	let via = $state(start?.fetchVia || 'wan');

	let added = $state.raw<GroupList[]>([]);
	let urlReady = $state(true);
	let excess = $state(0);
	let typed = $state(false);

	const EVERY: Record<number, () => string> = {
		0: m.m_firc_list_manual,
		3600: m.m_firc_list_hourly,
		21600: m.m_firc_list_6h,
		86400: m.m_firc_list_daily,
		604800: m.m_firc_list_weekly,
	};
	/** Срок, заданный не здесь, остаётся в выборе. */
	const intervals = $derived(
		[...new Set([...Object.keys(EVERY).map(Number), start?.interval ?? 0])]
			.sort((a, b) => a - b)
			.map((value) => ({ value: String(value), label: EVERY[value]?.() ?? m.m_firc_list_every({ time: formatDuration(value) }) })),
	);

	/** `group` — только у группы, что ходит сама: остальным `fircd` откажет. */
	const routes = $derived.by(() => {
		const kind = kindOf(group);
		const devices = new Set(names.tunnels.map((t) => t.device));
		const options = [
			{ value: 'wan', label: m.m_firc_list_via_wan() },
			...(kind === 'tunnels' || kind === 'blackhole' ? [{ value: 'group', label: m.m_firc_list_via_group() }] : []),
			...names.tunnels.map((t) => ({ value: t.id, label: t.description || t.id })),
			...names.interfaces
				.filter((i) => !devices.has(i.id) && i.role !== 'lan' && !['block', 'hosts', 'dns', 'blackhole'].includes(i.id))
				.map((i) => ({ value: `iface:${i.id}`, label: ifaceName(i.id, names) })),
		];
		const now = start?.fetchVia || 'wan';
		return options.some((o) => o.value === now) ? options : [...options, { value: now, label: now }];
	});
</script>

<EditDrawer
	title={start ? listTitle(start.url) : m.m_firc_list_add()}
	ready={start ? true : urlReady && added.length > 0}
	touched={start ? Number(interval) !== (start.interval ?? 0) || via !== (start.fetchVia || 'wan') : typed}
	doneLabel={start ? undefined : m.common_add()}
	ondone={() => ondone(start ? [{ ...start, interval: Number(interval), fetchVia: via }] : added)}
	{onclose}
	note={excess ? problem : undefined}
>
	{#if start}
		<Dropdown label={m.m_firc_list_interval()} value={interval} options={intervals} onchange={(v) => (interval = v)} fullWidth />
		<Dropdown label={m.m_firc_list_via()} value={via} options={routes} onchange={(v) => (via = v)} fullWidth />
	{:else}
		<ListPicker have={group.lists} bind:lists={added} bind:ready={urlReady} bind:touched={typed} bind:excess />
	{/if}
</EditDrawer>

{#snippet problem()}<ListsExcess count={excess} />{/snippet}
