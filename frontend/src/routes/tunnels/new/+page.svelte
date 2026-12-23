<script lang="ts">
	import { onDestroy } from 'svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/stores';
	import { notifications } from '$lib/stores/notifications';
	import { notifyActionFailure } from '$lib/utils/failure';
	import { PageContainer } from '$lib/components/layout';
	import { BackLink, Button, RadioGroup } from '$lib/components/ui';
	import TunnelConfigImportPanel, {
		type TunnelImportTab
	} from '$lib/components/tunnels/TunnelConfigImportPanel.svelte';
	import { decodeVpnLink, isVpnLink, vpnLinkUnsupportedPortalReason } from '$lib/utils/vpnlink';
	import { autoBackend, backendLabel, backendUnavailable, type TunnelBackend } from '$lib/utils/backendAvailability';
	import { importAndEnable } from '$lib/utils/tunnelActions';
	import { systemInfo as systemInfoStore } from '$lib/stores/system';
	import { tunnelNameError } from '$lib/utils/tunnelName';
	import { m } from '$lib/i18n';

	function normalizeTunnelImportTab(raw: string | null): TunnelImportTab {
		if (raw === 'file' || raw === 'paste' || raw === 'vpn') return raw;
		if (raw === 'phobos') return raw;
		if (raw === 'link') return 'vpn';
		return 'file';
	}

	const initialTab = normalizeTunnelImportTab($page.url.searchParams.get('tab'));

	let loading = $state(false);
	let left = false;
	onDestroy(() => (left = true));
	let importContent = $state('');
	let importName = $state('');
	let activeTab = $state<TunnelImportTab>(initialTab);
	let vpnPasteInput = $state('');
	let linkPreview = $state('');
	/** Вид, выбранный руками; null — решает панель. */
	let pickedBackend = $state<TunnelBackend | null>(null);
	let obfInstallUrl = $state('');

	let isObf = $derived(activeTab === 'phobos');
	let nameError = $derived(tunnelNameError(importName));

	const sysInfo = $derived($systemInfoStore.data);
	const nativewgOff = $derived(backendUnavailable('nativewg', sysInfo));
	const kernelOff = $derived(backendUnavailable('kernel', sysInfo));
	// Phobos ведёт только прошивка: WireGuard ходит в локальный релей.
	const backend = $derived<TunnelBackend>(isObf ? 'nativewg' : (pickedBackend ?? autoBackend(sysInfo)));
	const canPick = $derived(!isObf && sysInfo !== null && !nativewgOff && !kernelOff);
	const unavailable = $derived<TunnelBackend | null>(nativewgOff ? 'nativewg' : kernelOff ? 'kernel' : null);
	const canImport = $derived(!nameError && (!!importContent.trim() || (isObf && !!obfInstallUrl.trim())));

	// Sync activeTab → URL (?tab=). Mirrors what canonical Tabs urlParam
	// does — kept inline because this page uses a custom div-based tab UI.
	$effect(() => {
		const t = activeTab;
		const sp = new URLSearchParams($page.url.search);
		if (t === 'file') {
			sp.delete('tab');
		} else {
			sp.set('tab', t === 'vpn' ? 'vpn' : t);
		}
		const nextSearch = sp.toString();
		if (nextSearch === $page.url.searchParams.toString()) return;
		const target = $page.url.pathname + (nextSearch ? `?${nextSearch}` : '') + $page.url.hash;
		void goto(target, { replaceState: true, keepFocus: true, noScroll: true });
	});

	function handleFileLoaded(file: File) {
		if (!importName) {
			importName = file.name.replace(/\.conf$/i, '');
		}
	}

	/** Импорт из сырого текста (.conf или vpn:// с клиентским конфигом). Обновляет importContent после успешного декода vpn:// */
	async function executeImport(rawContent: string) {
		let content = rawContent.trim();
		if (nameError) return;
		if (!content && !(activeTab === 'phobos' && obfInstallUrl.trim())) {
			notifications.error(
				isObf
					? m.tunnel_edit_new_paste_obf()
					: m.tunnel_edit_new_paste_any()
			);
			return;
		}

		// Вкладка Phobos: конфиг без [instance] — это обычный WireGuard, из него
		// получился бы туннель без релея, падающий на старте с чужой ошибкой.
		// Install-ссылку проверяет бэкенд — её содержимого мы здесь не видим.
		if (activeTab === 'phobos' && content && !content.toLowerCase().startsWith('phobos://') && !/^\s*\[instance\]/im.test(content)) {
			notifications.error(m.tunnel_edit_new_phobos_needs_instance());
			return;
		}

		if (!isObf && isVpnLink(content)) {
			const unsupported = vpnLinkUnsupportedPortalReason(content);
			if (unsupported) {
				notifications.error(unsupported);
				return;
			}
			try {
				const result = decodeVpnLink(content);
				content = result.config;
				if (result.name && !importName) {
					importName = result.name;
				}
			} catch (e) {
				notifyActionFailure(m.tunnel_edit_new_vpn_decode_error(), e);
				return;
			}
		}

		importContent = content;

		loading = true;
		const tunnel = await importAndEnable({
			content: content || undefined,
			name: importName,
			backend,
			installUrl: isObf ? obfInstallUrl.trim() || undefined : undefined
		});
		loading = false;
		// Импорт идёт секунды: ушли со страницы — обратно не тащим.
		if (tunnel && !left) void goto(`/tunnels/${tunnel.id}`);
	}

	async function handleImport() {
		await executeImport(importContent);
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
	class="import-container"
	onsubmit={(e) => {
		e.preventDefault();
		void handleImport();
	}}
>
	<TunnelConfigImportPanel
		variant="page"
		bind:importContent
		bind:activeTab
		bind:vpnPasteInput
		bind:linkPreview
		obfuscatorTabs
		bind:obfInstallUrl
		onfileloaded={(file) => handleFileLoaded(file)}
		onregularconfig={(meta) => {
			if (meta.suggestedName && !importName) importName = meta.suggestedName;
		}}
	/>

	{#if !isObf}
		<p class="form-hint">{m.tunnel_edit_new_supported_hint()}</p>
	{/if}

	<div class="name-field">
		<label class="name-label" for="import-name">{m.tunnel_edit_name_label()}</label>
		<input
			type="text"
			id="import-name"
			class="field-input"
			class:is-error={!!nameError}
			bind:value={importName}
			placeholder={m.tunnel_edit_name_placeholder()}
		/>
		<p class="error-text" class:visible={!!nameError}>{nameError}</p>
	</div>

	{#if canPick || unavailable}
		<!-- Добавить нечем — причина видна сразу, а не под раскрытием. -->
		<details class="advanced" open={!!nativewgOff && (isObf || !!kernelOff)}>
			<summary>{m.tunnel_edit_advanced()}</summary>
			<div class="advanced-body">
				{#if canPick}
					<RadioGroup
						label={m.tunnel_edit_kind()}
						name="tunnel-backend"
						value={backend}
						options={[
							{ value: 'nativewg', label: backendLabel('nativewg') },
							{ value: 'kernel', label: backendLabel('kernel') },
						]}
						onchange={(v) => (pickedBackend = v as TunnelBackend)}
					/>
					<p class="kind-note">
						{backend === 'nativewg' ? m.tunnel_edit_backend_nativewg_desc() : m.tunnel_edit_backend_kernel_desc()}
						{#if !pickedBackend}{m.tunnel_edit_kind_auto()}.{/if}
					</p>
				{:else if unavailable}
					<p class="kind-off">{m.tunnel_edit_kind_unavailable({ name: backendLabel(unavailable), reason: unavailable === 'nativewg' ? nativewgOff : kernelOff })}</p>
					{#if unavailable === 'kernel' && sysInfo?.kernelModuleExists && sysInfo.kernelModuleLoadError}
						<details class="kind-details">
							<summary>{m.failure_details()}</summary>
							{sysInfo.kernelModuleLoadError}
						</details>
					{/if}
				{/if}
			</div>
		</details>
	{/if}

	<div class="submit">
		<Button variant="primary" size="md" type="submit" disabled={!canImport} {loading}>
			{m.tunnel_edit_add_button()}
		</Button>
	</div>
</form>
</PageContainer>

<style>
	.page-header {
		justify-content: flex-start;
	}

	.import-container {
		max-width: 700px;
		margin: 0 auto;
	}

	.form-hint {
		margin: 12px 0 0;
		font-size: 12px;
		color: var(--color-text-muted);
	}

	.name-field {
		margin-top: 20px;
	}

	.name-label {
		display: block;
		margin-bottom: 6px;
		font-size: 13px;
		font-weight: 500;
		color: var(--color-text-secondary);
	}

	.advanced {
		margin-top: 12px;
	}

	.advanced > summary {
		width: fit-content;
		font-size: 14px;
		color: var(--color-accent);
		cursor: pointer;
	}

	.advanced-body {
		margin-top: 12px;
		padding: 12px 16px;
		border-radius: 8px;
		background: var(--color-bg-tertiary);
	}

	.kind-note,
	.kind-off,
	.kind-details {
		margin: 8px 0 0;
		font-size: 13px;
		color: var(--color-text-muted);
	}

	.kind-off {
		margin: 0;
	}

	.kind-details {
		overflow-wrap: anywhere;
	}

	.kind-details summary {
		cursor: pointer;
	}

	.submit {
		margin-top: 20px;
	}
</style>
