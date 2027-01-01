<!-- Один сервер: `/servers/wireguard/<id>`. Монтируется заново на каждый id (`{#key}` у маршрута). -->
<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import { Copy } from 'lucide-svelte';
	import { ApiError } from '$lib/api/core';
	import { LoadError, PageContainer } from '$lib/components/layout';
	import EngineBar from '$lib/components/routing/EngineBar.svelte';
	import PageTop from '$lib/components/routing/PageTop.svelte';
	import { IconButton, Tabs } from '$lib/components/ui';
	import Plate from '$lib/components/ui/Plate.svelte';
	import { m } from '$lib/i18n';
	import { copyNotify } from '$lib/utils/copyNotify';
	import ClientsTab from './ClientsTab.svelte';
	import { ServerDraft } from './draft.svelte';
	import MaskingTab from './MaskingTab.svelte';
	import SavePanel from './SavePanel.svelte';
	import { serverOn, serverState } from './serverState';
	import SettingsTab from './SettingsTab.svelte';
	import StatePanel from './StatePanel.svelte';
	import { ServerStore } from './state.svelte';

	let { id }: { id: string } = $props();

	// svelte-ignore state_referenced_locally
	const store = new ServerStore(id);
	onMount(() => store.start());

	// Черновик живёт выше закладок: переход между ними введённое не теряет.
	// svelte-ignore state_referenced_locally
	const draft = new ServerDraft(id, () => store.read.reload());
	// Только чтения: живые данные клиентов черновика не касаются.
	$effect(() => {
		const data = store.read.data;
		if (data) untrack(() => draft.take(data));
	});

	const error = $derived(store.read.error);
	// Сервер удалён (и в другой вкладке тоже): прежние данные показывать нечего.
	const gone = $derived(error instanceof ApiError && error.status === 404);
	const server = $derived(gone ? null : store.server);
	const view = $derived(server && serverState(server.state));

	let tab = $state('clients');
	const tabs = $derived([
		{ id: 'clients', label: m.m_awgserver_tab_clients(), badge: server?.peers.length },
		{ id: 'settings', label: m.m_awgserver_tab_settings() },
		...(server?.mode === 'wireguard' ? [] : [{ id: 'masking', label: m.m_awgserver_tab_masking() }]),
	]);
	/** Закладка из адреса, которой у этого сервера нет, — это «Клиенты». */
	const shown = $derived(tabs.some((t) => t.id === tab) ? tab : 'clients');
</script>

<PageContainer width="full">
	<PageTop back={{ href: '/servers/wireguard', label: m.m_awgserver_back() }} description={m.m_awgserver_desc()} />
	{#if gone}
		<Plate>{m.m_awgserver_not_found()}</Plate>
	{:else if error}
		<LoadError title={m.m_awgserver_load_failed()} {error} onretry={() => store.read.reload()} />
	{/if}
	{#if server && view}
		<div class="head">
			<EngineBar
				on={serverOn(server.state)}
				title={server.name}
				label={server.name}
				badge={{ state: view.badge, text: view.text() }}
				busy={store.switches.busy[server.id]}
				mixed={server.state === 'unknown'}
				locked={server.state === 'missing' || server.state === 'unknown'}
				ontoggle={(on) => void store.toggle(on)}
			>
				{#if server.endpoint}
					{@const endpoint = server.endpoint}
					<div class="endpoint">
						{m.m_awgserver_endpoint()} <b>{endpoint}</b>
						<IconButton ariaLabel={m.common_copy()} title={m.common_copy()} onclick={() => void copyNotify(endpoint)}>
							<Copy size={14} />
						</IconButton>
					</div>
				{/if}
			</EngineBar>
			<StatePanel {server} {draft} reread={() => store.read.reload()} />
		</div>
		<Tabs {tabs} active={shown} onchange={(next) => (tab = next)} urlParam="tab" defaultTab="clients" />
		{#if shown === 'clients'}
			<ClientsTab
				{server}
				busy={store.switches.busy}
				ontoggle={(peer, on) => void store.togglePeer(peer, on)}
				onchanged={() => store.read.reload()}
			/>
		{:else if draft.form}
			<div class="tab-content">
				{#if shown === 'settings'}
					<SettingsTab {server} {draft} />
				{:else}
					{#if server.state === 'missing'}<div class="note"><Plate tone="warn">{m.m_awgserver_missing_fields()}</Plate></div>{/if}
					<div class="masking" inert={server.state === 'missing'}><MaskingTab mode={server.mode} {draft} /></div>
				{/if}
			</div>
		{/if}
		<SavePanel {server} {draft} />
	{/if}
</PageContainer>

<style>
	.head {
		margin-bottom: 16px;
	}

	.note {
		margin-bottom: 16px;
	}

	.note :global(.ui-plate) {
		margin-top: 0;
	}

	.masking[inert] {
		opacity: 0.6;
	}

	.endpoint {
		color: var(--color-text-secondary);
		overflow-wrap: anywhere;
	}

	.endpoint b {
		font-weight: 500;
		color: var(--color-text-primary);
	}
</style>
