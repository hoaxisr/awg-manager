<script lang="ts">
	import { m } from '$lib/i18n';
	import type { ConnectionsResponse } from '$lib/types';
	import { Monitor, X, Network } from 'lucide-svelte';
	let {
		data,
		value,
		query,
		offset,
		onchoose,
		onquery,
		onpage,
		onclose,
	}: {
		data: ConnectionsResponse | null;
		value: string;
		query: string;
		offset: number;
		onchoose: (k: string) => void;
		onquery: (q: string) => void;
		onpage: (n: number) => void;
		onclose: () => void;
	} = $props();
	let invalid = $state('');
	let list = $derived(data?.monitor?.clients ?? data?.byClient ?? []);
	let max = $derived(Math.max(1, ...list.map((i) => i.count)));
</script>

<div class="devices">
	<div class="cm-line">
		<b>{data && !data.monitor ? m.cm_top() : m.cm_devices()}</b><button
			class="cm-push"
			aria-label={m.common_close()}
			onclick={onclose}><X size={15} /></button
		>
	</div>
	{#if data?.monitor && (data.monitor.sources > 8 || query)}
		<input
			type="search"
			class="field-input compact"
			value={invalid || query}
			aria-invalid={!!invalid}
			placeholder={m.cm_find()}
			aria-label={m.cm_find()}
			oninput={(e) => {
				const v = e.currentTarget.value;
				invalid = new TextEncoder().encode(v).length > 512 ? v : '';
				if (!invalid) onquery(v);
			}}
		/>
	{/if}
	{#if invalid}<small role="alert">{m.cx_invalid()} 512</small>{/if}
	{#if data?.monitor}<small>{m.cx_all()}</small>
		<button class="device" aria-pressed={!value} onclick={() => onchoose('')}
			><Network size={15} />{m.cm_all()} <small class="cm-push">{data.stats.total}</small></button
		>
	{/if}
	{#each list as item (item.key)}
		<button
			class="device"
			aria-pressed={value === item.key}
			disabled={item.key === '@other'}
			onclick={() => onchoose(item.key)}
		>
			<Monitor size={15} /><span
				>{item.key === '@other' ? m.connections_other() : item.label || item.address || item.key}
				{#if item.multiple && !item.label}
					…{/if}{#if item.address && item.label}<small>{item.address}{item.multiple ? ' …' : ''}</small>{/if}
				<span class="track"><span style:width={(100 * item.count) / max + '%'}></span></span></span
			>
			<small class="cm-push">{item.count}</small></button
		>
	{:else}<small>{m.connections_no_data()}</small>{/each}
	{#if data?.monitor && data.monitor.matches > 50}
		<div class="cm-line">
			<button onclick={() => onpage(offset - 50)} disabled={offset === 0}>← {m.common_back()}</button><button
				onclick={() => onpage(offset + 50)}
				disabled={offset + list.length >= data.monitor.matches}>{m.cm_more()} →</button
			>
		</div>
	{/if}
	<small>{m.cm_pre()}</small>
</div>

<style>
	.devices > .cm-line {
		justify-content: space-between;
		margin-bottom: 8px;
	}
	.devices .device {
		display: flex;
		justify-content: flex-start;
		text-align: left;
		width: 100%;
		border: 0;
		border-bottom: 1px solid var(--color-border);
		border-radius: 0;
		gap: 8px;
		padding: 12px 6px;
		align-items: flex-start;
		overflow-wrap: anywhere;
	}
	.device > span {
		flex: 1;
		min-width: 0;
	}
	.device small {
		display: block;
		font-size: 11px;
	}
	.track {
		display: block;
		margin-top: 6px;
		background: var(--color-border);
		height: 3px;
	}
	.track span {
		display: block;
		background: var(--color-accent);
		height: 100%;
	}
	.devices > small {
		display: block;
		margin-top: 10px;
	}
	.device :global(svg) {
		flex: none;
	}
	@media (max-width: 900px) {
		.devices > .cm-line:first-child {
			display: none;
		}
	}
</style>
