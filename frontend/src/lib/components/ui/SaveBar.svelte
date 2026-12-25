<!-- Нижняя полоса страницы с черновиком: есть несохранённое — прилипает к низу окна, нет — её нет в DOM. -->
<script lang="ts">
	import { m } from '$lib/i18n';
	import Button from './Button.svelte';

	interface Props {
		dirty: boolean;
		saving?: boolean;
		onsave: () => void;
		oncancel: () => void;
	}

	let { dirty, saving = false, onsave, oncancel }: Props = $props();
</script>

{#if dirty}
	<div class="save-bar">
		<Button variant="primary" loading={saving} onclick={() => onsave()}>{m.common_save()}</Button>
		<Button disabled={saving} onclick={() => oncancel()}>{m.common_cancel()}</Button>
	</div>
{/if}

<style>
	.save-bar {
		position: sticky;
		bottom: 0;
		z-index: var(--z-sticky-secondary);
		display: flex;
		gap: 10px;
		margin-top: 20px;
		padding: 14px 0;
		background: var(--color-bg-primary);
		border-top: 1px solid var(--color-border);
	}
</style>
