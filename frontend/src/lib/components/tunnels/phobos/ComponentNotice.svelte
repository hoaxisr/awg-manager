<!-- Компонента PhobosWG нет или он не работает: сказать и дать это исправить. -->
<script lang="ts">
	import { installModule, type CatalogView } from '$lib/api/coreModules';
	import Notice from '$lib/components/routing/Notice.svelte';
	import { Button } from '$lib/components/ui';
	import FailureNotice from '$lib/components/updates/FailureNotice.svelte';
	import VersionBlock from '$lib/components/updates/VersionBlock.svelte';
	import { blockOf } from '$lib/components/updates/versions';
	import { failures, titleOf } from '$lib/components/updates/view';
	import { locale, m } from '$lib/i18n';
	import { catalog } from '$lib/stores/moduleCatalog';
	import { modules } from '$lib/stores/modules';
	import { notifyActionFailure } from '$lib/utils/failure';
	import { formatBytes } from '$lib/utils/format';
	import { UPDATES_HREF } from '$lib/utils/settingsLink';
	import { MODULE } from './api';

	/** `absent` — не установлен; иначе установлен и не работает. */
	let { absent, text }: { absent: boolean; text: string } = $props();

	const data = $derived($catalog.data);
	const list = $derived($modules.data ?? []);
	const entry = $derived(data?.modules.find((c) => c.name === MODULE));
	const size = $derived(entry?.diskBytes);
	const block = $derived(absent ? blockOf(entry) : null);
	const installing = $derived(data?.operation?.name === MODULE);
	const failed = $derived(data && failures(list, data, locale.current).find((f) => f.name === MODULE));
	let sending = $state(false);

	const titleFor = (name: string) => titleOf(name, list, data ?? ({ modules: [], operation: null } as unknown as CatalogView), locale.current);

	async function install(): Promise<void> {
		sending = true;
		try {
			await installModule(MODULE);
		} catch (e) {
			notifyActionFailure(m.m_phobos_install_failed(), e);
		}
		await Promise.all([modules.refetch(), catalog.refetch()]);
		sending = false;
	}
</script>

{#snippet actions()}
	{#if block}
		<span><VersionBlock {block} /></span>
	{:else if absent}
		<Button variant="primary" size="md" loading={sending || installing} disabled={!!data?.operation} onclick={() => void install()}>
			{m.components_third_install()}
		</Button>
	{:else}
		<Button size="md" href={UPDATES_HREF}>{m.m_phobos_component_open()}</Button>
	{/if}
{/snippet}

<Notice tone="warn" text={absent && size ? `${text} ${m.m_phobos_component_size({ size: formatBytes(size, 1) })}` : text} {actions}>
	<b>{absent ? m.m_phobos_component_needed() : m.m_phobos_component_down()}</b>
</Notice>
{#if failed}
	<FailureNotice failure={failed} title={titleFor} operating={!!data?.operation} reload={() => catalog.refetch()} />
{/if}

<style>
	b {
		font-weight: 500;
	}
</style>
