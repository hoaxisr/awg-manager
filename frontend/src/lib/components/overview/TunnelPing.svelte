<!-- Пинг в строке туннеля: лента последних проверок и задержка последней. -->
<script lang="ts">
	import ChecksStrip from '$lib/components/tunnels/ChecksStrip.svelte';
	import type { CheckEntry, TunnelCheck } from '$lib/api/tunnels';
	import { formatLocale } from '$lib/i18n';
	import { glueUnits } from '$lib/utils/format';
	import { latencyText } from '$lib/utils/latencyText';

	interface Props {
		check: TunnelCheck;
		/** `undefined` — журнал не прочитан: без ленты. */
		entries: CheckEntry[] | undefined;
	}

	let { check, entries }: Props = $props();

	const latency = $derived(latencyText(check));
	const silent = $derived(latency !== '' && !check.last?.ok && check.last?.latencyMs === undefined);
</script>

<div class="ping">
	{#if entries}
		<!-- На паузе проверки не идут: прежние столбцы выдали бы себя за нынешние. -->
		<ChecksStrip entries={check.state === 'paused' ? [] : entries} locale={formatLocale()} compact blank />
	{/if}
	<span class="latency" class:silent class:none={!latency}>{latency ? glueUnits(latency) : '—'}</span>
</div>

<style>
	.ping {
		display: flex;
		align-items: center;
		justify-content: flex-end;
		gap: 10px;
		margin-bottom: 4px;
	}
	.latency {
		min-width: 64px;
		color: var(--color-text-primary);
		font-size: 15px;
		font-weight: 500;
		font-variant-numeric: tabular-nums;
		text-align: right;
		white-space: nowrap;
	}
	.silent {
		color: var(--color-error);
	}
	.none {
		color: var(--color-text-muted);
		font-weight: 400;
	}
</style>
