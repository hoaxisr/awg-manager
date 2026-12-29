<!-- Закладка «Журнал»: вид — в адресе; читается только то, что на экране. -->
<script lang="ts">
	import { SegmentedControl } from '$lib/components/ui';
	import Plate from '$lib/components/ui/Plate.svelte';
	import { m } from '$lib/i18n';
	import { CaptureStore } from './capture.svelte';
	import { DnsStatsStore } from './dnsStats.svelte';
	import DnsStatsView from './DnsStatsView.svelte';
	import { EventsStore } from './events.svelte';
	import EventsView from './EventsView.svelte';
	import type { Group, Hosts, Tunnel } from './groupTypes';
	import LeaksView from './LeaksView.svelte';

	interface Props {
		view: string | null;
		onview: (view: string) => void;
		groups: Group[];
		tunnels: Tunnel[];
		hosts: Hosts;
		/** Перечитать группы после добавления правила. */
		changed: () => unknown;
		/** Маршрутизация работает: иначе читать не у кого. */
		on: boolean;
		readonly?: boolean;
	}

	let { view, onview, groups, tunnels, hosts, changed, on, readonly = false }: Props = $props();

	const VIEWS = [
		{ value: 'dns', label: m.m_firc_jr_view_dns() },
		{ value: 'events', label: m.m_firc_jr_view_events() },
		{ value: 'queries', label: m.m_firc_jr_view_queries() },
		{ value: 'leaks', label: m.m_firc_jr_view_leaks() },
	];
	const current = $derived(VIEWS.find((v) => v.value === view)?.value ?? VIEWS[0].value);

	// Живут с закладкой: курсор и отбор переживают смену вида, уход с закладки всё отпускает.
	const events = new EventsStore();
	const stats = new DnsStatsStore(() => changed());
	const capture = new CaptureStore(() => Promise.all([changed(), events.load()]));
</script>

{#if !on}
	<Plate>{m.m_firc_jr_off()}</Plate>
{:else}
	{#if current === 'dns'}
		<DnsStatsView {switcher} store={stats} {groups} {hosts} {readonly} />
	{:else if current === 'leaks'}
		<LeaksView {switcher} store={capture} {events} {groups} {hosts} {readonly} />
	{:else}
		{#key current}
			<EventsView {switcher} store={events} queries={current === 'queries'} {tunnels} {hosts} />
		{/key}
	{/if}
{/if}

{#snippet switcher()}
	<div class="views">
		<SegmentedControl ariaLabel={m.m_firc_jr_view()} value={current} options={VIEWS} onchange={onview} />
	</div>
{/snippet}

<style>
	/* Четыре вида в строку на телефоне не читаются. */
	@media (max-width: 640px) {
		.views {
			width: 100%;
		}

		.views :global(.segmented-control) {
			display: grid;
			grid-template-columns: repeat(2, minmax(0, 1fr));
			height: auto;
		}
	}
</style>
