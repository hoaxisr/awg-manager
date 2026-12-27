<script lang="ts">
	// Колокольчик в шапке: счётчик и цвет самого важного непрочитанного.
	import { Bell } from 'lucide-svelte';
	import { unreadCount, unreadSeverity } from '$lib/stores/notificationCenter';
	import { m } from '$lib/i18n';

	let { onclick }: { onclick: () => void } = $props();

	const badgeLabel = $derived($unreadCount > 99 ? '99+' : String($unreadCount));
	const bellAria = $derived(
		$unreadCount > 0 ? m.notif_bell_unread({ count: $unreadCount }) : m.notif_title(),
	);
</script>

<button
	type="button"
	class="notif-trigger"
	class:has-unread={$unreadCount > 0}
	class:is-error={$unreadSeverity === 'error'}
	class:is-warning={$unreadSeverity === 'warning'}
	aria-label={bellAria}
	{onclick}
>
	<span class="notif-chip">
		<Bell size={16} aria-hidden="true" />
		{#if $unreadCount > 0}
			<span class="notif-count" aria-hidden="true">{badgeLabel}</span>
			<span class="notif-pip" aria-hidden="true"></span>
		{/if}
	</span>
</button>

<style>
	.notif-trigger {
		display: inline-flex;
		align-items: center;
		padding: 0;
		margin: 0;
		background: transparent;
		border: none;
		color: var(--color-text-muted);
		cursor: pointer;
		font: inherit;
	}

	.notif-trigger:focus-visible .notif-chip {
		outline: 2px solid var(--color-accent);
		outline-offset: 2px;
	}

	.notif-chip {
		position: relative;
		display: inline-flex;
		align-items: center;
		justify-content: center;
		gap: 0.3rem;
		min-width: 28px;
		height: 28px;
		padding: 0 0.35rem;
		box-sizing: border-box;
		border: 1px solid transparent;
		border-radius: var(--radius-sm);
		color: inherit;
		transition:
			background var(--t-fast) ease,
			color var(--t-fast) ease,
			border-color var(--t-fast) ease;
	}

	.notif-trigger:not(.has-unread) .notif-chip {
		padding: 0;
		width: 28px;
	}

	@media (pointer: coarse) {
		.notif-chip,
		.notif-trigger:not(.has-unread) .notif-chip {
			min-width: 40px;
			height: 40px;
		}
	}

	.notif-trigger:hover .notif-chip {
		background: var(--color-bg-hover);
		color: var(--color-accent);
	}

	.notif-trigger.has-unread.is-error .notif-chip {
		background: var(--color-error-tint);
		border-color: var(--color-error-border);
		color: var(--ndwu-color-red-60);
		padding-inline: 0.45rem 0.55rem;
	}

	.notif-trigger.has-unread.is-error:hover .notif-chip {
		background: color-mix(in srgb, var(--color-error) 28%, transparent);
		color: var(--color-error);
	}

	.notif-trigger.has-unread.is-warning .notif-chip {
		background: var(--color-warning-tint);
		border-color: var(--color-warning-border);
		color: var(--color-warning);
		padding-inline: 0.45rem 0.55rem;
	}

	.notif-trigger.has-unread.is-warning:hover .notif-chip {
		background: color-mix(in srgb, var(--color-warning) 28%, transparent);
		color: var(--color-warning);
	}

	.notif-count {
		font-size: 12px;
		font-weight: 700;
		font-variant-numeric: tabular-nums;
		letter-spacing: -0.02em;
		line-height: 1;
		color: currentColor;
	}

	/* Empty ring sitting on the chip's top-right border corner */
	.notif-pip {
		position: absolute;
		top: -3px;
		right: -3px;
		width: 8px;
		height: 8px;
		box-sizing: border-box;
		border-radius: var(--radius-pill);
		background: var(--color-bg-secondary);
		border: 1.5px solid currentColor;
		pointer-events: none;
	}
</style>
