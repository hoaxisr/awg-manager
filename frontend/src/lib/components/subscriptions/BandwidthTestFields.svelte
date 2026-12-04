<script lang="ts">
	import { m } from '$lib/i18n';
	import type { SubscriptionBandwidthTest } from '$lib/types';

	let { value = $bindable() }: { value?: SubscriptionBandwidthTest } = $props();

	function toggle(enabled: boolean) {
		value = enabled
			? { url: '', minKbps: 1000, maxBytes: 262144, timeoutSec: 8, intervalSec: 300 }
			: undefined;
	}
</script>

<label class="toggle">
	<input type="checkbox" checked={!!value} onchange={(e) => toggle(e.currentTarget.checked)} />
	{m.subscriptions_bandwidth_enable()}
</label>
{#if value}
	<p>{m.subscriptions_bandwidth_hint()}</p>
	<details>
		<summary>{m.bandwidth_options()}</summary>
		<label>
			{m.subscriptions_bandwidth_url()}
			<input type="url" placeholder={m.bandwidth_default_url()} bind:value={value.url} />
		</label>
		<div class="limits">
			<label>
				{m.subscriptions_bandwidth_min()}
				<input type="number" min="1" required bind:value={value.minKbps} />
			</label>
			<label>
				{m.subscriptions_bandwidth_bytes()}
				<input type="number" min="16384" max="4194304" required bind:value={value.maxBytes} />
			</label>
			<label>
				{m.subscriptions_bandwidth_timeout()}
				<input type="number" min="1" max="60" required bind:value={value.timeoutSec} />
			</label>
			<label>
				{m.subscriptions_bandwidth_interval()}
				<input type="number" min="30" max="86400" required bind:value={value.intervalSec} />
			</label>
		</div>
		<p>{m.subscriptions_bandwidth_size_hint()}</p>
	</details>
{/if}

<style>
	label { display: grid; gap: 0.3rem; }
	.toggle { display: flex; align-items: center; gap: 0.5rem; }
	.limits { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(12rem, 100%), 1fr)); gap: 0.5rem; }
	input:not([type='checkbox']) {
		min-width: 0;
		padding: 0.4375rem 0.625rem;
		border: 1px solid var(--color-border);
		border-radius: var(--radius-sm, 4px);
		background: var(--color-bg-primary);
		color: var(--color-text-primary);
		font: inherit;
	}
	p { margin: 0; color: var(--color-text-secondary); }
</style>
