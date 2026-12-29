<!-- «Ещё N узлов в запасе»: флаги до пяти стран и «+M» для остальных; для чтеца — одна подпись. -->
<script lang="ts">
	import { locale, m } from '$lib/i18n';
	import { countryName, countryOf, flagEmoji } from './country';

	let { names }: { names: string[] } = $props();

	const SHOWN = 5;
	const countries = $derived([...new Set(names.flatMap((n) => countryOf(n).code ?? []))]);
	const rest = $derived(countries.length - SHOWN);
	const spoken = $derived(countries.map((c) => countryName(c, locale.current)).join(', '));
</script>

<div class="line">
	<span class="text">{m.m_proxy_reserve({ count: names.length })}</span>
	{#if countries.length}
		<span class="flags" role="img" aria-label={m.m_proxy_reserve_countries({ countries: spoken })}>
			{countries.slice(0, SHOWN).map(flagEmoji).join('')}
		</span>
		{#if rest > 0}<span class="text" aria-hidden="true">+{rest}</span>{/if}
	{/if}
</div>

<style>
	.line {
		display: flex;
		align-items: center;
		flex-wrap: wrap;
		gap: 4px 12px;
	}

	.text {
		font-size: 13px;
		color: var(--color-text-muted);
	}

	.text:first-child {
		flex: 1;
		min-width: 0;
	}

	.flags {
		font-size: 18px;
		letter-spacing: 3px;
		line-height: 1;
	}
</style>
