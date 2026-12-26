<script lang="ts">
	import { onDestroy, onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/stores';
	import { BODY_MAX, create, system, type SystemInfo, type TunnelCreate } from '$lib/api/tunnels';
	import { ApiError } from '$lib/api/core';
	import { tunnels } from '$lib/stores/tunnels';
	import { notifications } from '$lib/stores/notifications';
	import { PageContainer } from '$lib/components/layout';
	import { BackLink, Button, Dropdown, Input } from '$lib/components/ui';
	import TunnelConfigImportPanel, {
		type TunnelImportTab
	} from '$lib/components/tunnels/TunnelConfigImportPanel.svelte';
	import { decodeVpnLink, isVpnLink, vpnLinkUnsupportedPortalReason } from '$lib/utils/vpnlink';
	import { autoBackend, backendLabel, backendUnavailable, type TunnelBackend } from '$lib/utils/backendAvailability';
	import { failureText, notifyFailure } from '$lib/utils/failure';
	import { tunnelNameError } from '$lib/utils/tunnelName';
	import { m, uiText, type UiText } from '$lib/i18n';

	const tab = $page.url.searchParams.get('tab');

	let activeTab = $state<TunnelImportTab>(tab === 'paste' ? 'paste' : tab === 'vpn' || tab === 'link' ? 'vpn' : 'file');
	let importContent = $state('');
	let name = $state('');
	let vpnPasteInput = $state('');
	let linkPreview = $state('');
	/** Вид, выбранный руками; null — решает панель. */
	let picked = $state<TunnelBackend | null>(null);
	let info = $state<SystemInfo | null>(null);
	let busy = $state(false);
	/** Почему не добавлен: отказ ядра или самой формы. */
	let refused = $state<UiText>('');
	let left = false;
	onDestroy(() => (left = true));

	// Ответ ждёт и «Добавить»: вид ядро само не выбирает.
	let infoReady: Promise<unknown> = Promise.resolve();
	onMount(() => {
		infoReady = system().then((s) => (info = s)).catch(() => null);
	});

	const nameError = $derived(tunnelNameError(name.trim()));
	const nativewgOff = $derived(backendUnavailable('nativewg', info));
	const kernelOff = $derived(backendUnavailable('kernel', info));
	const canPick = $derived(info !== null && !nativewgOff && !kernelOff);
	const nothing = $derived(!!nativewgOff && !!kernelOff);
	const off = $derived(
		(['nativewg', 'kernel'] as const)
			.map((backend) => ({ backend, reason: backend === 'nativewg' ? nativewgOff : kernelOff }))
			.filter((x) => x.reason),
	);
	const backend = $derived<TunnelBackend>((canPick && picked) || autoBackend(info));

	async function add(): Promise<void> {
		if (busy || nameError || nothing) return;
		let content = importContent.trim();
		if (!content) {
			refused = () => m.tunnel_edit_new_paste_any();
			return;
		}
		let title = name.trim();
		if (isVpnLink(content)) {
			const unsupported = vpnLinkUnsupportedPortalReason(content);
			if (unsupported) {
				refused = unsupported;
				return;
			}
			try {
				const link = decodeVpnLink(content);
				content = link.config;
				title ||= link.name;
			} catch (e) {
				refused = () => failureText(m.tunnel_edit_new_vpn_decode_error(), e);
				return;
			}
		}
		title ||= m.tunnel_new_default_name();

		busy = true;
		refused = '';
		await infoReady;
		const body: TunnelCreate = {
			name: title,
			enabled: true,
			backend,
			// У nativewg маршрут по умолчанию ядро запрещает.
			defaultRoute: backend === 'kernel',
			wan: 'auto',
			conf: content,
		};
		if (new Blob([JSON.stringify(body)]).size > BODY_MAX) {
			refused = () => m.tunnel_new_conf_too_large();
			busy = false;
			return;
		}
		try {
			const { id } = await create(body);
			notifications.success(m.tunnel_added_on({ name: title }));
			await tunnels.refetch();
			// Ушли со страницы, пока шёл запрос, — обратно не тащим.
			if (!left) void goto(`/tunnels/${id}`);
		} catch (e) {
			busy = false;
			if (left) notifyFailure((reason) => m.tunnel_import_failed({ reason }), e);
			else refused = e instanceof ApiError ? e.message : () => failureText(m.tunnel_new_add_failed(), e);
		}
	}
</script>

<svelte:head>
	<title>{m.tunnel_edit_new_page_title()}</title>
</svelte:head>

<PageContainer>
	<div class="page-header">
		<BackLink href="/tunnels" />
		<h2 class="page-title">{m.tunnel_edit_new_heading()}</h2>
	</div>

	<form
		class="new-tunnel"
		onsubmit={(e) => {
			e.preventDefault();
			void add();
		}}
	>
		<section class="kv-section">
			<h2 class="kv-title">{m.tunnel_new_conf_title()}</h2>
			<p class="kv-desc">{m.tunnel_edit_new_supported_hint()}</p>
			<TunnelConfigImportPanel
				bind:importContent
				bind:activeTab
				bind:vpnPasteInput
				bind:linkPreview
				urlParam="tab"
				onfileloaded={(file) => (name ||= file.name.replace(/\.conf$/i, ''))}
				onregularconfig={(meta) => (name ||= meta.suggestedName ?? '')}
			/>
		</section>

		<section class="kv-section">
			<h2 class="kv-title">{m.tunnel_new_tunnel_title()}</h2>
			<div class="fields">
				<Input
					id="import-name"
					label={m.tunnel_edit_name_label()}
					placeholder={m.tunnel_edit_name_placeholder()}
					error={nameError}
					fullWidth
					bind:value={name}
				/>
				{#if canPick}
					<Dropdown
						label={m.tunnel_edit_kind()}
						value={backend}
						options={[
							{ value: 'nativewg', label: backendLabel('nativewg') },
							{ value: 'kernel', label: backendLabel('kernel') },
						]}
						hint={(backend === 'nativewg' ? m.tunnel_edit_backend_nativewg_desc() : m.tunnel_edit_backend_kernel_desc()) +
							(picked ? '' : ` ${m.tunnel_edit_kind_auto()}.`)}
						fullWidth
						onchange={(v) => (picked = v as TunnelBackend)}
					/>
				{/if}
				{#each off as x (x.backend)}
					<p class="kv-desc">{m.tunnel_edit_kind_unavailable({ name: backendLabel(x.backend), reason: x.reason })}</p>
				{/each}
			</div>
		</section>

		{#if refused}
			<p class="refused" role="alert">{uiText(refused)}</p>
		{/if}
		<Button variant="primary" size="md" type="submit" disabled={!!nameError || nothing || !importContent.trim()} loading={busy}>
			{m.tunnel_edit_add_button()}
		</Button>
	</form>
</PageContainer>

<style>
	.page-header {
		justify-content: flex-start;
	}

	.new-tunnel {
		max-width: 700px;
		margin: 0 auto;
	}

	.fields {
		display: flex;
		flex-direction: column;
		gap: 8px;
		margin-top: 8px;
	}

	.fields .kv-desc {
		margin: 0;
	}

	.refused {
		margin: 0 0 12px;
		font-size: 13px;
		color: var(--color-error);
		overflow-wrap: anywhere;
	}
</style>
