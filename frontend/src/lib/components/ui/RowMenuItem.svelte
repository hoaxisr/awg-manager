<script lang="ts">
	import type { Snippet } from 'svelte';

	interface Props {
		/** close() из RowMenu: меню закрывается до вызова действия. */
		close: () => void;
		onclick: () => void;
		disabled?: boolean;
		title?: string;
		danger?: boolean;
		/** Черта над пунктом — начало новой группы. */
		divider?: boolean;
		children: Snippet;
	}

	let { close, onclick, disabled = false, title, danger = false, divider = false, children }: Props = $props();
</script>

<button
	type="button"
	role="menuitem"
	class="row-menu-item"
	class:danger
	class:divider
	{disabled}
	{title}
	onclick={() => {
		close();
		onclick();
	}}
>
	{@render children()}
</button>

<style>
	.row-menu-item {
		display: block;
		width: 100%;
		padding: 8px 12px;
		border: 0;
		border-radius: var(--radius-sm);
		background: none;
		font: inherit;
		font-size: 14px;
		text-align: left;
		color: var(--color-text-primary);
		cursor: pointer;
	}

	.row-menu-item:hover:not(:disabled) {
		background: var(--ndwu-color-brand-5);
	}

	.row-menu-item:disabled {
		color: var(--color-text-muted);
		cursor: not-allowed;
	}

	.row-menu-item.danger:not(:disabled) {
		color: var(--color-error);
	}

	.row-menu-item.divider {
		margin-top: 4px;
		border-top: 1px solid var(--color-border);
		border-radius: 0 0 var(--radius-sm) var(--radius-sm);
	}
</style>
