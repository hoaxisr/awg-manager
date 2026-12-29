<!-- «Как выбирать узел»: порядок, сколько узлов сразу, фоновая проверка скорости; остальное — в окне. -->
<script lang="ts">
	import PageCard from '$lib/components/routing/PageCard.svelte';
	import { Button, Dropdown, Input, SegmentedControl, Toggle } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { byLatency, byOrder, setMinimum, setSlow, SLOW_MBPS } from './tunnelSelect';
	import type { TunnelConfig } from './tunnelTypes';

	interface Props {
		tunnel: TunnelConfig;
		/** Сохранённое: к нему возвращаются переключения туда и обратно. */
		base: TunnelConfig | null;
		readonly?: boolean;
		problem?: string;
		onedit: (change: Partial<TunnelConfig>) => void;
		ontune: () => void;
	}

	let { tunnel, base, readonly = false, problem, onedit, ontune }: Props = $props();

	const number = (text: string) => (/^\d+$/.test(text.trim()) ? Number(text) : undefined);

	/** Введённое в «Узлов одновременно»: стёртое не подменяется единицей под пальцами. */
	let typed = $state<string | null>(null);
	const active = $derived(typed !== null && number(typed) === tunnel.active ? typed : String(tunnel.active ?? 1));
	/** Порядок на задержку перевёл переключатель «Избегать медленных узлов», а не человек. */
	let moved = false;

	function pick(select: string) {
		moved = false;
		onedit(select === 'order' ? byOrder(tunnel, base) : byLatency(tunnel, base));
	}

	function slow(on: boolean) {
		if (on) moved = tunnel.select !== 'latency';
		onedit(setSlow(tunnel, on, base, moved));
	}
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
			onchange={pick}
		/>
		<Input
			label={m.m_firc_active()}
			inputmode="numeric"
			value={active}
			disabled={readonly}
			oninput={(v) => ((typed = v), onedit({ active: number(v) }))}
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
			onchange={slow}
		/>
		{#if tunnel.bandwidth}
			<Input
				label={m.m_firc_slow_min()}
				inputmode="numeric"
				value={String(tunnel.bandwidth.minMbps ?? '')}
				hint={tunnel.bandwidth.minMbps === undefined ? m.m_firc_slow_min_default({ mbps: SLOW_MBPS }) : undefined}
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
