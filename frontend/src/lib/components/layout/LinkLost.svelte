<!-- Полосы над содержимым: связи с ядром нет (кроме перезапуска, о котором просили) или версии разошлись. Страница под ними остаётся (panel.md B30, B31). -->
<script lang="ts">
	import { m } from '$lib/i18n';
	import { link, mismatch, restarting } from '$lib/stores/link';
</script>

<div class="bars" role="alert">
	{#if $link === 'down' && !$restarting}<p>{m.link_lost()}</p>{/if}
	{#if $mismatch}<p>{m.link_version_mismatch($mismatch)}</p>{/if}
</div>

<style>
	/* Видна и на прокрученной странице. */
	.bars {
		position: sticky;
		top: var(--app-header-height);
		z-index: var(--z-sticky-secondary);
	}

	p {
		padding: 0.5rem 1rem;
		border-bottom: 1px solid var(--ndwu-color-red-15);
		background: var(--ndwu-color-red-10);
		color: var(--color-text-primary);
		font-size: 0.875rem;
		overflow-wrap: anywhere;
	}
</style>
