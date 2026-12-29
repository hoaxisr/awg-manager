<!-- Задержка крупно справа в строке «Обзора»; перед ней — лента проверок, если есть. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import { glueUnits } from '$lib/utils/format';

	interface Props {
		/** Пусто — неизвестна. */
		text: string;
		/** Нет ответа — красным. */
		silent?: boolean;
		children?: Snippet;
	}

	let { text, silent = false, children }: Props = $props();
</script>

<div class="ping">
	{@render children?.()}
	<span class="latency" class:silent class:none={!text}>{text ? glueUnits(text) : '—'}</span>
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
	/* Место под число держат ради ленты слева: без неё на телефоне число уезжало от края. */
	.latency:only-child {
		min-width: 0;
	}
	.silent {
		color: var(--color-error);
	}
	.none {
		color: var(--color-text-muted);
		font-weight: 400;
	}
</style>
