<!-- «Как выбирать узел»: порядок, сколько узлов сразу, фоновая проверка скорости; остальное — в окне. -->
<script lang="ts">
	import PageCard from '$lib/components/routing/PageCard.svelte';
	import { Button, Dropdown, Input, SegmentedControl, Toggle } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { byLatency, byOrder, setMinimum, setSlow } from './tunnelSelect';
	import type { TunnelConfig } from './tunnelTypes';

	interface Props {
		tunnel: TunnelConfig;
		readonly?: boolean;
		problem?: string;
		onedit: (change: Partial<TunnelConfig>) => void;
		ontune: () => void;
	}

	let { tunnel, readonly = false, problem, onedit, ontune }: Props = $props();

	const number = (text: string) => (/^\d+$/.test(text.trim()) ? Number(text) : undefined);
</script>

<PageCard id="select" title={m.m_firc_select()} {problem}>
	<div class="fields">
		<SegmentedControl
			value={tunnel.select ?? 'order'}
			options={[
				{ value: 'order', label: m.m_firc_select_order() },
				{ value: 'latency', label: m.m_firc_select_latency() },
			]}
			ariaLabel={m.m_firc_select()}
			disabled={readonly}
			fullWidth
			onchange={(v) => onedit(v === 'order' ? byOrder(tunnel) : byLatency(tunnel))}
		/>
		<Input
			label={m.m_firc_active()}
			inputmode="numeric"
			value={String(tunnel.active ?? 1)}
			disabled={readonly}
			oninput={(v) => onedit({ active: number(v) })}
			fullWidth
		/>
		<Dropdown
			label={m.m_firc_by()}
			value={tunnel.by ?? 'connection'}
			options={[
				{ value: 'connection', label: m.m_firc_by_connection() },
				{ value: 'site', label: m.m_firc_by_site() },
				{ value: 'site-client', label: m.m_firc_by_site_client() },
			]}
			disabled={readonly}
			fullWidth
			onchange={(v) => onedit({ by: v as TunnelConfig['by'] })}
		/>
		<Toggle
			size="sm"
			spinner="overlay"
			controlled
			label={m.m_firc_slow()}
			hint={m.m_firc_slow_hint()}
			checked={!!tunnel.bandwidth}
			disabled={readonly}
			onchange={(on) => onedit(setSlow(tunnel, on))}
		/>
		{#if tunnel.bandwidth}
			<Input
				label={m.m_firc_slow_min()}
				inputmode="numeric"
				value={String(tunnel.bandwidth.minMbps ?? '')}
				disabled={readonly}
				oninput={(v) => onedit(setMinimum(tunnel, number(v)))}
				fullWidth
			/>
		{/if}
		{#if !readonly}<div><Button variant="link" onclick={ontune}>{m.m_firc_tune()}</Button></div>{/if}
	</div>
</PageCard>

<style>
	.fields {
		display: flex;
		flex-direction: column;
		gap: 14px;
	}
</style>
