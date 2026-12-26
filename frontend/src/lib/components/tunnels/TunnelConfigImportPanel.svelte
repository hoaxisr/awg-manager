<script lang="ts">
	import AmneziaConfEditor from './AmneziaConfEditor.svelte';
	import VpnLinkPasteImport from './VpnLinkPasteImport.svelte';
	import { Tabs } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import { BODY_MAX } from '$lib/api/tunnels';
	import { m } from '$lib/i18n';
	import { Upload, Check } from 'lucide-svelte';

	export type TunnelImportTab = 'file' | 'paste' | 'vpn';

	interface Props {
		variant?: 'page' | 'modal';
		importContent?: string;
		activeTab?: TunnelImportTab;
		vpnPasteInput?: string;
		linkPreview?: string;
		/** Хранить вкладку в этом параметре адреса. */
		urlParam?: string;
		onregularconfig?: (meta: { suggestedName?: string }) => void;
		/** Вызывается после успешного чтения файла (например, подсказка имени). */
		onfileloaded?: (file: File, content: string) => void;
	}

	let {
		variant = 'page',
		importContent = $bindable(''),
		activeTab = $bindable<TunnelImportTab>('file'),
		vpnPasteInput = $bindable(''),
		linkPreview = $bindable(''),
		urlParam,
		onregularconfig,
		onfileloaded
	}: Props = $props();

	const CONF_PLACEHOLDER = '[Interface]\nPrivateKey = ...\nAddress = 10.0.0.2/32\n\n[Peer]\nPublicKey = ...\nEndpoint = vpn.example.com:51820\nAllowedIPs = 0.0.0.0/0';

	const tabs = $derived([
		{ id: 'file', label: m.tunnel_edit_import_tab_file() },
		{ id: 'paste', label: m.tunnel_edit_import_tab_paste() },
		{ id: 'vpn', label: m.tunnel_edit_import_tab_link() }
	]);

	let fileInput = $state<HTMLInputElement>();
	let dragOver = $state(false);

	function handleFileSelect(event: Event) {
		const input = event.target as HTMLInputElement;
		if (input.files?.[0]) {
			readFile(input.files[0]);
		}
	}

	function handleDrop(event: DragEvent) {
		event.preventDefault();
		dragOver = false;
		if (event.dataTransfer?.files?.[0]) {
			readFile(event.dataTransfer.files[0]);
		}
	}

	function handleDragOver(event: DragEvent) {
		event.preventDefault();
		dragOver = true;
	}

	function handleDragLeave() {
		dragOver = false;
	}

	function readFile(file: File) {
		// Ядро тело длиннее не примет; читать такое в поле незачем.
		if (file.size > BODY_MAX) {
			notifications.error(m.tunnel_new_conf_too_large());
			return;
		}
		const reader = new FileReader();
		reader.onload = (e) => {
			const content = e.target?.result as string;
			if (content && content.trim()) {
				importContent = content;
				onfileloaded?.(file, content);
				notifications.success(m.tunnel_edit_import_file_loaded_toast({ name: file.name }));
			} else {
				notifications.error(m.tunnel_edit_import_file_empty_toast({ name: file.name }));
			}
		};
		reader.onerror = () => {
			notifications.error(m.tunnels_read_file_failed());
		};
		reader.readAsText(file);
	}
</script>

<div class="import-panel" class:import-panel--modal={variant === 'modal'}>
	<Tabs {tabs} active={activeTab} onchange={(id) => (activeTab = id as TunnelImportTab)} {urlParam} />

	<div class="tab-content">
		{#if activeTab === 'file'}
			<div
				class="file-drop-zone"
				class:drag-over={dragOver}
				class:has-content={!!importContent.trim()}
				ondrop={handleDrop}
				ondragover={handleDragOver}
				ondragleave={handleDragLeave}
				role="button"
				tabindex="0"
				onclick={() => fileInput?.click()}
				onkeydown={(e) => e.key === 'Enter' && fileInput?.click()}
			>
				<input
					type="file"
					accept=".conf,text/plain,application/octet-stream"
					bind:this={fileInput}
					onchange={handleFileSelect}
					style="display: none"
				>
				<div class="drop-content">
					{#if importContent.trim()}
						<Check size={variant === 'page' ? 32 : 24} strokeWidth={1.5} style="flex-shrink:0; color:var(--color-success)" />
						<div>
							<p class="drop-title">{m.tunnel_edit_import_loaded_title()}</p>
							<p class="drop-hint">{m.tunnel_edit_import_loaded_hint()}</p>
						</div>
					{:else}
						<Upload size={variant === 'page' ? 32 : 24} strokeWidth={1.5} style="flex-shrink:0; color:var(--color-text-muted)" />
						<div>
							<p class="drop-title">{m.tunnel_edit_import_drop_title()}</p>
							<p class="drop-hint">{m.tunnel_edit_import_drop_hint()}</p>
						</div>
					{/if}
				</div>
			</div>
		{:else if activeTab === 'paste'}
			<AmneziaConfEditor bind:value={importContent} {variant} placeholder={CONF_PLACEHOLDER} />
		{:else}
			<VpnLinkPasteImport
				bind:value={vpnPasteInput}
				bind:configContent={importContent}
				bind:linkPreview
				{variant}
				{onregularconfig}
			/>
		{/if}
	</div>
</div>

<style>
	.tab-content {
		margin-top: 12px;
	}

	.file-drop-zone {
		min-height: 160px;
		padding: 12px;
		border: 1px dashed var(--color-border);
		border-radius: var(--radius-sm);
		display: flex;
		align-items: center;
		justify-content: center;
		cursor: pointer;
	}

	.import-panel--modal .file-drop-zone {
		min-height: 120px;
	}

	.file-drop-zone:hover,
	.file-drop-zone.drag-over {
		border-color: var(--color-accent);
		background: var(--color-accent-tint);
	}

	.file-drop-zone.has-content {
		border-color: var(--color-success);
		border-style: solid;
	}

	.drop-content {
		display: flex;
		align-items: center;
		gap: 12px;
	}

	.drop-title {
		margin: 0;
		font-size: 14px;
		color: var(--color-text-primary);
	}

	.drop-hint {
		margin: 2px 0 0;
		font-size: 13px;
		color: var(--color-text-muted);
	}
</style>
