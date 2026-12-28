<script lang="ts">
	import type { Snippet } from 'svelte';

	interface Props {
		title: string;
		description?: string;
		actions?: Snippet;
		/** Показывается вместо children, когда count === 0. */
		empty?: Snippet;
		children: Snippet;
		/** Нет — число неизвестно и не показывается. */
		count?: number;
	}

	let { title, description, actions, empty, children, count }: Props = $props();
</script>

<section class="tunnel-section">
	<header class="section-head">
		<div class="section-titles">
			<h2 class="section-title">{title}{#if count !== undefined}{' '}<span class="section-count">{count}</span>{/if}</h2>
			{#if description}
				<p class="section-desc">{description}</p>
			{/if}
		</div>
		{#if actions}
			<div class="section-actions">{@render actions()}</div>
		{/if}
	</header>

	{#if count === 0}
		{#if empty}
			<div class="section-empty">{@render empty()}</div>
		{/if}
	{:else}
		{@render children()}
	{/if}
</section>

<style>
	.tunnel-section {
		margin-bottom: 24px;
	}

	.section-head {
		display: flex;
		align-items: flex-end;
		justify-content: space-between;
		gap: 12px;
		margin-bottom: 8px;
	}

	.section-title {
		margin: 0;
		font-size: 16px;
		font-weight: 600;
		color: var(--color-text-primary);
	}

	.section-count {
		margin-left: 8px;
		font-size: 13px;
		font-weight: 400;
		color: var(--color-text-muted);
	}

	.section-desc {
		margin: 2px 0 0;
		font-size: 13px;
		color: var(--color-text-muted);
	}

	.section-actions {
		display: flex;
		align-items: center;
		gap: 8px;
		flex-shrink: 0;
	}

	/* Телефон: 760 = TUNNEL_MOBILE_LAYOUT_MAX_WIDTH_PX, как у таблицы. заголовок сверху, кнопки под ним с переносом. */
	@media (max-width: 760px) {
		.section-head {
			flex-direction: column;
			align-items: stretch;
		}

		.section-actions {
			flex-wrap: wrap;
			flex-shrink: 1;
		}
	}

	.section-empty {
		padding: 16px;
		border-radius: var(--radius);
		background: var(--color-bg-tertiary);
		color: var(--color-text-secondary);
		font-size: 14px;
	}
</style>
