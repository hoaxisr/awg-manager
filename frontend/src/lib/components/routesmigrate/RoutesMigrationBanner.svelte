<script module lang="ts">
	// Окно открывается само один раз за загрузку страницы.
	let autoOpened = false;
</script>

<script lang="ts">
	import { onMount } from 'svelte';
	import { m } from '$lib/i18n';
	import { api } from '$lib/api/client';
	import { onResourceInvalidated } from '$lib/stores/storeRegistry';
	import { Button } from '$lib/components/ui';
	import type { RoutesMigrationState } from '$lib/types/routesmigrate';
	import RoutesMigrationModal from './RoutesMigrationModal.svelte';

	let migration = $state<RoutesMigrationState | null>(null);
	let open = $state(false);

	async function load() {
		try {
			migration = await api.routesMigrationGet();
			if (migration.pending && !autoOpened) {
				autoOpened = true;
				open = true;
			}
		} catch {
			// Баннер необязателен: сбой чтения не мешает работе страницы.
		}
	}

	onMount(() => {
		void load();
		return onResourceInvalidated('routesMigration', () => void load());
	});
</script>

{#if migration?.pending}
	<div class="rm-banner" role="status">
		<span>{m.routes_migration_banner()}</span>
		<Button size="sm" variant="primary" onclick={() => (open = true)}>{m.routes_migration_banner_open()}</Button>
	</div>
{/if}
<!-- Вне {#if pending}: после переноса pending гаснет, а итог нужно дочитать. -->
{#if migration}
	<RoutesMigrationModal {open} data={migration} onclose={() => (open = false)} onchange={() => void load()} />
{/if}

<style>
	.rm-banner {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 0.75rem;
		padding: 0.5rem 1rem;
		font-size: 0.875rem;
		background: var(--bg-secondary, transparent);
		border-bottom: 1px solid var(--border);
	}
</style>
