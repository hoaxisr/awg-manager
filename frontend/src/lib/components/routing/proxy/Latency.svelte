<!-- Задержка: столбики силы сигнала и число. Цвет — не единственный признак: есть число и подпись для чтеца. -->
<script lang="ts">
	import { m } from '$lib/i18n';
	import { BAD_MS, SLOW_MS } from '$lib/utils/checks';
	import { formatMs } from '$lib/utils/format';

	let { ms }: { ms?: number } = $props();

	/** Пороги ленты проверок: быстрые, медленные, совсем медленные. */
	const level = $derived(
		ms === undefined
			? null
			: ms <= SLOW_MS
				? { bars: 4, tone: 'good', text: m.m_proxy_latency_good }
				: ms <= BAD_MS
					? { bars: 2, tone: 'warn', text: m.m_proxy_latency_slow }
					: { bars: 1, tone: 'bad', text: m.m_proxy_latency_bad },
	);
</script>

{#if level && ms !== undefined}
	<span class="latency {level.tone}">
		<span class="bars" aria-hidden="true">
			{#each [1, 2, 3, 4] as n (n)}<i class:on={n <= level.bars}></i>{/each}
		</span>
		<span>{formatMs(Math.round(ms))}</span>
		<span class="sr-only">{level.text()}</span>
	</span>
{:else}
	<span class="none">—</span>
{/if}

<style>
	.latency {
		display: inline-flex;
		align-items: center;
		gap: 8px;
		white-space: nowrap;
	}

	.bars {
		display: flex;
		align-items: flex-end;
		gap: 2px;
		height: 14px;
	}

	i {
		width: 3px;
		border-radius: 1px;
		background: var(--color-border);
	}

	i:nth-child(1) {
		height: 5px;
	}

	i:nth-child(2) {
		height: 8px;
	}

	i:nth-child(3) {
		height: 11px;
	}

	i:nth-child(4) {
		height: 14px;
	}

	.good i.on {
		background: var(--color-success);
	}

	.warn i.on {
		background: var(--color-warning);
	}

	.bad i.on {
		background: var(--color-error);
	}

	.none {
		color: var(--color-text-muted);
	}
</style>
