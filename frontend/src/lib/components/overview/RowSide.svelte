<!-- Правая часть строки туннеля на «Обзоре»: лента проверок и трафик. -->
<script lang="ts">
	import type { CheckEntry, TunnelCheck } from '$lib/api/tunnels';
	import { m } from '$lib/i18n';
	import { glueUnits } from '$lib/utils/format';
	import TunnelPing from './TunnelPing.svelte';

	interface Props {
		check: TunnelCheck | null;
		/** `undefined` — журнал не прочитан: без ленты. */
		entries: CheckEntry[] | undefined;
		/** Скорость сейчас; пусто — нет. */
		rate: string;
		/** Объём; нет — нечего показывать. */
		volume: string | undefined;
	}

	let { check, entries, rate, volume }: Props = $props();
</script>

{#if check}<TunnelPing {check} {entries} />{/if}
{#if volume}
	<div class="rates">
		{#if rate}<div class="now">{glueUnits(rate)}</div>{/if}
		{glueUnits(m.tunnel_traffic_total({ volume }))}
	</div>
{/if}

<style>
	.rates {
		color: var(--color-text-muted);
		font-size: 0.75rem;
		font-variant-numeric: tabular-nums;
		text-align: right;
	}
	.now {
		color: var(--color-text-primary);
		font-size: 0.8125rem;
	}
</style>
