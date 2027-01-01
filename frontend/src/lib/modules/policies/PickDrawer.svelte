<!-- Окно «добавить в политику»: отметить и записать; отказ — над кнопками, отмеченное остаётся. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import DeviceChecklist, { type CheckRow } from '$lib/components/routing/DeviceChecklist.svelte';
	import EditDrawer from '$lib/components/routing/EditDrawer.svelte';
	import { m } from '$lib/i18n';
	import type { Writes } from './state.svelte';
	import WriteProblem from './WriteProblem.svelte';

	interface Props {
		title: string;
		/** Видимые строки. */
		rows: Omit<CheckRow, 'checked'>[];
		/** Что ещё можно добавить, включая спрятанное отбором. */
		available: string[];
		chosen: string[];
		doneLabel?: (count: number) => string;
		writes: Writes;
		/** `true` — принято, окно закрывается. */
		onadd: (added: string[]) => Promise<boolean>;
		onclose: () => void;
		search?: string;
		onsearch?: (search: string) => void;
		filters?: Snippet;
		nothing?: boolean;
		/** Над списком. */
		children?: Snippet;
	}

	let { title, rows, available, chosen = $bindable(), doneLabel, writes, onadd, onclose, search, onsearch, filters, nothing, children }: Props = $props();

	const added = $derived(available.filter((key) => chosen.includes(key)));

	async function done() {
		if (await onadd(added)) onclose();
	}
</script>

<EditDrawer
	{title}
	doneLabel={added.length && doneLabel ? doneLabel(added.length) : m.common_add()}
	ready={added.length > 0 && !writes.request.busy}
	touched={added.length > 0}
	ondone={done}
	{onclose}
>
	{@render children?.()}
	<DeviceChecklist
		rows={rows.map((r) => ({ ...r, checked: chosen.includes(r.key) }))}
		onmark={(key, on) => (chosen = on ? [...chosen, key] : chosen.filter((x) => x !== key))}
		{search}
		{onsearch}
		{filters}
		{nothing}
	/>
	{#snippet note()}<WriteProblem {writes} />{/snippet}
</EditDrawer>
