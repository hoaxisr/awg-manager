<!-- Карточка по центру окна под шапкой: вход и подтверждение адреса панели. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import { Card } from '$lib/components/ui';
	import BrandLogoMark from './BrandLogoMark.svelte';

	interface Props {
		title: string;
		subtitle?: string;
		width?: number;
		/** Над знаком: переключатель языка. */
		top?: Snippet;
		children: Snippet;
	}

	let { title, subtitle, width = 380, top, children }: Props = $props();
</script>

<div class="gate">
	<div class="gate-card" style:max-width="{width}px">
		<Card padding="lg">
			{@render top?.()}
			<div class="header">
				<BrandLogoMark dimension={52} />
				<h1>{title}</h1>
				{#if subtitle}<p class="subtitle">{subtitle}</p>{/if}
			</div>
			{@render children()}
		</Card>
	</div>
</div>

<style>
	.gate {
		min-height: calc(100dvh - var(--app-header-height));
		display: flex;
		align-items: center;
		justify-content: center;
		padding: 1rem;
	}

	.gate-card {
		width: 100%;
	}

	/* Отступ — здесь: сброс margin из styles/base.css сильнее утилит Tailwind. */
	.header {
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: 0.5rem;
		margin-bottom: 1.5rem;
		text-align: center;
	}

	h1 {
		font-size: 1.5rem;
		line-height: 1.25;
	}

	.subtitle {
		color: var(--color-text-secondary);
		font-size: 0.875rem;
	}
</style>
