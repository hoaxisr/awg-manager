<script lang="ts">
	import { DEFAULT_BANDWIDTH_MIN_KBPS } from '$lib/constants/subscription';
	import { m } from '$lib/i18n';
	import { bandwidthSupported } from '$lib/stores/memberBandwidth.svelte';
	import type { SubscriptionBandwidthTest } from '$lib/types';

	let { value = $bindable() }: { value?: SubscriptionBandwidthTest } = $props();

	function toggle(enabled: boolean) {
		value = enabled
			? { url: '', minKbps: DEFAULT_BANDWIDTH_MIN_KBPS, maxBytes: 262144, timeoutSec: 8, intervalSec: 300 }
			: undefined;
	}
</script>

<!-- Without the capability the box can only be cleared: a saved setting must not block other edits with 412. -->
<label class="toggle">
	<input
		type="checkbox"
		checked={!!value}
		disabled={!$bandwidthSupported && !value}
		onchange={(e) => toggle(e.currentTarget.checked)}
	/>
	{m.subscriptions_bandwidth_enable()}
</label>
{#if value || !$bandwidthSupported}
	<p>{m.subscriptions_bandwidth_hint()}</p>
{/if}
{#if value}
	<details>
		<summary>{m.subscriptions_bandwidth_options()}</summary>
		<label>
			{m.subscriptions_bandwidth_url()}
			<input class="field-input" type="url" placeholder={m.subscriptions_bandwidth_default_url()} bind:value={value.url} />
		</label>
		<div class="limits">
			<label>
				{m.subscriptions_bandwidth_min()}
				<input class="field-input" type="number" min="1" required bind:value={value.minKbps} />
			</label>
			<label>
				{m.subscriptions_bandwidth_bytes()}
				<input class="field-input" type="number" min="16384" max="4194304" required bind:value={value.maxBytes} />
			</label>
			<label>
				{m.subscriptions_bandwidth_timeout()}
				<input class="field-input" type="number" min="1" max="60" required bind:value={value.timeoutSec} />
			</label>
			<label>
				{m.subscriptions_bandwidth_interval()}
				<input class="field-input" type="number" min="30" max="86400" required bind:value={value.intervalSec} />
			</label>
		</div>
		<p>{m.subscriptions_bandwidth_size_hint()}</p>
		<p>{m.subscriptions_bandwidth_manual_hint()}</p>
	</details>
{/if}

<style>
	label { display: grid; gap: 0.3rem; }
	.toggle { display: flex; align-items: center; gap: 0.5rem; }
	.limits { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(12rem, 100%), 1fr)); gap: 0.5rem; }
	p { margin: 0; color: var(--color-text-secondary); }
</style>
