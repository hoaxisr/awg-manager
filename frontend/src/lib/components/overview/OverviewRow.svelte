<!-- Строка туннеля или прокси на «Обзоре»: выключатель, имя и состояние слева, замеры справа. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import { Toggle } from '$lib/components/ui';

	interface Props {
		checked: boolean;
		/** Положение неизвестно. */
		mixed?: boolean;
		busy?: boolean;
		locked?: boolean;
		name: string;
		href: string;
		meta: string;
		/** Подпись выключателя. */
		label?: string;
		ontoggle: (on: boolean) => void;
		status: Snippet;
		/** Нет — правой колонки нет. */
		side?: Snippet;
	}

	let { checked, mixed = false, busy = false, locked = false, name, href, meta, label = name, ontoggle, status, side }: Props = $props();
</script>

<li class="row">
	<Toggle {checked} {mixed} onchange={ontoggle} loading={busy} disabled={busy || locked} ariaLabel={label} size="sm" spinner="overlay" controlled />
	<div class="name">
		<a {href}>{name}</a>
		<span class="meta">{meta}</span>
		<div class="status">{@render status()}</div>
	</div>
	{#if side}<div class="side">{@render side()}</div>{/if}
</li>

<style>
	.row {
		display: flex;
		align-items: flex-start;
		gap: 0.75rem;
		padding: 0.75rem 0;
		border-bottom: 1px solid var(--color-border);
	}
	.name {
		display: flex;
		flex: 1;
		min-width: 0;
		flex-direction: column;
	}
	.name a {
		overflow: hidden;
		color: var(--color-text-primary);
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.name a:hover {
		color: var(--color-accent);
	}
	.meta {
		margin: 2px 0 6px;
		color: var(--color-text-muted);
		font-size: 0.75rem;
	}
	.status {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 2px 8px;
	}
	@container (max-width: 420px) {
		.row {
			flex-wrap: wrap;
		}
		/* Рядом с переключателем — только имя; замеры под ним с тем же отступом. */
		.name {
			flex-basis: calc(100% - 48px);
		}
		.side {
			flex-basis: 100%;
			margin-top: -4px;
			padding-left: 48px;
		}
		.side :global(.ping) {
			justify-content: flex-start;
		}
		.side :global(.rates) {
			text-align: left;
		}
	}
</style>
