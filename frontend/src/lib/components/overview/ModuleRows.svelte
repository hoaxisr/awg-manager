<!-- «Обзор» → Туннели: строки туннелей компонентов, после туннелей ядра. -->
<script lang="ts">
	import { Badge } from '$lib/components/ui';
	import type { ModuleTunnel } from '$lib/api/moduleTunnels';
	import { moduleTraffic, moduleTunnelHref } from '$lib/components/tunnels/sections/moduleRows';
	import { locale, m } from '$lib/i18n';
	import { moduleTitle, modules } from '$lib/stores/modules';
	import { traffic } from '$lib/stores/traffic.svelte';
	import { glueUnits } from '$lib/utils/format';
	import { moduleTunnelStatus } from '$lib/utils/moduleTunnelState';
	import { toggleModuleTunnel } from '$lib/utils/setModuleTunnelEnabled';
	import { badgeState } from '$lib/utils/tunnelState';
	import type { CheckLogs } from './checkLogs';
	import OverviewRow from './OverviewRow.svelte';
	import RowSide from './RowSide.svelte';
	import { rateText } from './tunnelLive';

	interface Props {
		list: ModuleTunnel[];
		/** `null` — журнал проверок не прочитан. */
		logs: CheckLogs | null;
	}

	let { list, logs }: Props = $props();

	let busy = $state<Record<string, boolean>>({});

	async function toggle(t: ModuleTunnel): Promise<void> {
		busy[t.id] = true;
		await toggleModuleTunnel(t);
		delete busy[t.id];
	}
</script>

{#each list as t (t.id)}
	{@const title = moduleTitle($modules.data, t.module, locale.current)}
	{@const st = moduleTunnelStatus(t, title)}
	{@const live = t.state === 'running'}
	{@const check = t.check.state === 'off' ? null : t.check}
	{@const volume = moduleTraffic(t, live ? traffic.data?.tunnels[t.id] : undefined)}
	{@const rate = live ? rateText(t, traffic.data) : ''}
	<OverviewRow
		checked={t.enabled ?? false}
		mixed={t.enabled === undefined}
		ontoggle={() => toggle(t)}
		busy={busy[t.id]}
		locked={t.moduleState !== 'running'}
		name={t.name}
		href={moduleTunnelHref(t.id)}
		meta={`${t.kind} · ${m.tunnels_module_component({ name: title })}`}
		side={check || volume ? side : undefined}
	>
		{#snippet status()}
			<Badge state={badgeState(st.tone)}>{st.text}</Badge>
			{#if st.sub}<span class="note">{glueUnits(st.sub)}</span>{/if}
			{#if st.action}<a class="kv-link" href={st.action.href}>{st.action.label}</a>{/if}
		{/snippet}
	</OverviewRow>
	{#snippet side()}
		<RowSide {check} entries={logs ? (logs[t.id] ?? []) : undefined} {rate} {volume} />
	{/snippet}
{/each}

<style>
	.note {
		color: var(--color-text-muted);
		font-size: 0.75rem;
		overflow-wrap: anywhere;
	}
</style>
