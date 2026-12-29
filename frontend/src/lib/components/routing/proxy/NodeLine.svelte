<!-- Узел в карточке прокси: флаг, имя, задержка и скорость. Узко — показатели уходят под имя. -->
<script lang="ts">
	import Latency from './Latency.svelte';
	import NodeFlag from './NodeFlag.svelte';
	import Speed from './Speed.svelte';
	import { countryOf } from './country';

	interface Props {
		name: string;
		ms?: number;
		mbps?: number;
		/** Самый быстрый узел прокси. */
		fastest?: number;
		/** Почему не отвечает: вместо показателей. */
		why?: string;
	}

	let { name, ms, mbps, fastest = 0, why }: Props = $props();

	const node = $derived(countryOf(name));
</script>

<div class="line" data-node={name}>
	<NodeFlag code={node.code} />
	<span class="name">{node.name}</span>
	{#if why}
		<small class="why">{why}</small>
	{:else}
		<span class="meters">
			<Latency {ms} />
			{#if mbps !== undefined}<Speed {mbps} max={fastest} />{/if}
		</span>
	{/if}
</div>

<style>
	.line {
		display: flex;
		align-items: center;
		flex-wrap: wrap;
		gap: 4px 12px;
		min-height: 36px;
	}

	.name {
		flex: 1 1 140px;
		min-width: 0;
		overflow-wrap: anywhere;
	}

	.meters {
		display: inline-flex;
		align-items: center;
		gap: 16px;
		margin-left: auto;
		font-variant-numeric: tabular-nums;
	}

	.why {
		flex-basis: 100%;
		padding-left: 40px;
		font-size: 13px;
		color: var(--color-error);
	}

	/* Имя в строке не помещается: показатели — под ним, от его начала. */
	@container proxy-card (max-width: 420px) {
		.meters {
			flex-basis: 100%;
			padding-left: 40px;
			margin-left: 0;
		}
	}
</style>
