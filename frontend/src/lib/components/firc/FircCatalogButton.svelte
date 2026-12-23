<!-- Каталог сервисов над AWGM Route: выбранный сервис становится группой firc
     через выбранный интерфейс. Пишет через прокси демона; вкладка групп
     перечитывает себя сама (onWrite вендорного fetcher). -->
<script lang="ts">
	import { get } from 'svelte/store';
	import { m } from '$lib/i18n';
	import { Button, type DropdownOption } from '$lib/components/ui';
	import { ServiceCatalogModal } from '$lib/components/catalog';
	import { notifications } from '$lib/stores/notifications';
	import { notifyFailure } from '$lib/utils/failure';
	import { loadPresetCatalog, presetCatalog } from '$lib/stores/presets';
	import { fetcher } from '$lib/firc-ui/utils/fetcher';
	import { fetchInterfaces, interfaces } from '$lib/firc-ui/data/interfaces.svelte';
	import { ifaceTitle, isSynthetic } from '$lib/firc-ui/data/iface-choices';
	import { isFircApplicablePreset, presetToFircGroup } from '$lib/utils/catalog-firc';
	import type { CatalogPreset } from '$lib/types';
	import { Layers } from 'lucide-svelte';

	let open = $state(false);
	let loading = $state(false);
	let submitting = $state(false);
	let groupNames = $state<string[]>([]);
	let tunnelOptions = $state<DropdownOption[]>([]);

	async function openCatalog() {
		loading = true;
		try {
			const [groups] = await Promise.all([
				fetcher.get<{ groups?: { name: string }[] }>('/groups'),
				fetchInterfaces(),
				loadPresetCatalog(),
			]);
			groupNames = (groups.groups ?? []).map((g) => g.name);
			const usable = interfaces.list.filter((i) => !isSynthetic(i.id));
			tunnelOptions = [...usable.filter((i) => i.role === 'tunnel'), ...usable.filter((i) => i.role !== 'tunnel')].map(
				(i) => ({ value: i.id, label: ifaceTitle(i).title }),
			);
			open = true;
		} catch {
			// fetcher уже показал ошибку запроса.
		} finally {
			loading = false;
		}
	}

	/** fircd отвечает JSON-текстом — достаём из него саму причину. */
	function daemonError(e: unknown): unknown {
		try {
			return JSON.parse((e as Error).message).error ?? e;
		} catch {
			return e;
		}
	}

	async function create(presets: CatalogPreset[], iface: string) {
		submitting = true;
		const catalog = get(presetCatalog);
		let created = 0;
		// По одному: ошибка на сервисе не мешает остальным.
		for (const p of presets) {
			try {
				await fetcher('/groups?save=true', {
					method: 'POST',
					headers: { 'Content-Type': 'application/json' },
					body: JSON.stringify(presetToFircGroup(p, catalog, iface)),
					quiet: true,
				});
				created++;
			} catch (e) {
				notifyFailure((error) => m.firc_catalog_failed({ name: p.name, error }), daemonError(e));
			}
		}
		submitting = false;
		if (created > 0) notifications.success(m.firc_catalog_created({ count: created }));
		open = false;
	}
</script>

<Button variant="secondary" size="sm" onclick={openCatalog} disabled={loading}>
	{#snippet iconBefore()}<Layers size={15} />{/snippet}
	{m.firc_catalog_button()}
</Button>

<ServiceCatalogModal
	bind:open
	footer="tunnel"
	{tunnelOptions}
	presetFilter={isFircApplicablePreset}
	markExisting
	existingNames={groupNames}
	hideDownloadRouteNote
	warnLargeDnsLists={false}
	{submitting}
	onclose={() => (open = false)}
	oncreate={create}
/>
