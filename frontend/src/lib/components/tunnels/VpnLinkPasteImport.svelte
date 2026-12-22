<script lang="ts">
	import AmneziaConfEditor from './AmneziaConfEditor.svelte';
	import {
		classifyVpnLink,
		decodeVpnLink,
		isVpnLink,
		vpnLinkUnsupportedPortalReason
	} from '$lib/utils/vpnlink';
	import { m, uiText, type UiText } from '$lib/i18n';
	import { failureText } from '$lib/utils/failure';

	interface Props {
		/** vpn:// ввод */
		value?: string;
		/** Распознанный .conf клиентской ссылки */
		configContent?: string;
		linkPreview?: string;
		variant?: 'page' | 'modal';
		placeholder?: string;
		/** Клиентская vpn:// с декодированным конфигом */
		onregularconfig?: (meta: { suggestedName?: string }) => void;
	}

	let {
		value = $bindable(''),
		configContent = $bindable(''),
		linkPreview = $bindable(''),
		variant = 'page',
		placeholder,
		onregularconfig
	}: Props = $props();

	let linkError = $state<UiText>('');

	let vpnDebounceTimer: ReturnType<typeof setTimeout> | null = null;
	let vpnAnalysisGen = 0;

	const previewVariant = $derived(variant === 'modal' ? 'modal-preview' : 'preview');

	function scheduleVpnPasteAnalysis() {
		if (vpnDebounceTimer) clearTimeout(vpnDebounceTimer);
		vpnDebounceTimer = setTimeout(() => void runVpnPasteAnalysis(), 420);
	}

	/** Немедленный анализ (вкладка / вставка из буфера) */
	export async function analyzeNow() {
		if (vpnDebounceTimer) {
			clearTimeout(vpnDebounceTimer);
			vpnDebounceTimer = null;
		}
		await runVpnPasteAnalysis();
	}

	async function runVpnPasteAnalysis() {
		if (vpnDebounceTimer !== null) {
			clearTimeout(vpnDebounceTimer);
			vpnDebounceTimer = null;
		}

		const gen = ++vpnAnalysisGen;

		const raw = value.trim();
		linkError = '';
		linkPreview = '';
		configContent = '';

		if (!raw) return;

		if (!isVpnLink(raw)) {
			linkError = () => m.tunnel_edit_vpn_expected();
			return;
		}

		if (classifyVpnLink(raw) === 'regular') {
			try {
				const result = decodeVpnLink(raw);
				if (gen !== vpnAnalysisGen) return;
				linkPreview = result.config;
				configContent = result.config;
				if (result.name) {
					onregularconfig?.({ suggestedName: result.name });
				}
			} catch (e) {
				configContent = '';
				linkError = failureText(m.tunnel_edit_vpn_decode_error(), e);
			}
			return;
		}

		// Ключ облачного портала Amnezia (Free или Premium) — не принимается.
		const portalBlock = vpnLinkUnsupportedPortalReason(raw);
		if (portalBlock) linkError = portalBlock;
	}
</script>

<div class="vpn-import-stack" class:vpn-import-stack--modal={variant === 'modal'}>
	<textarea
		class="config-textarea vpn-paste-input"
		class:vpn-paste-input--modal={variant === 'modal'}
		bind:value
		oninput={scheduleVpnPasteAnalysis}
		onpaste={() => queueMicrotask(() => void runVpnPasteAnalysis())}
		placeholder={placeholder ?? m.tunnel_edit_vpn_placeholder()}
		spellcheck="false"
	></textarea>
	{#if linkError}
		<p class="link-error">{uiText(linkError)}</p>
	{/if}
	{#if linkPreview}
		<AmneziaConfEditor bind:value={linkPreview} variant={previewVariant} readonly />
	{/if}
</div>

<style>
	.vpn-import-stack {
		display: flex;
		flex-direction: column;
		gap: 0;
	}

	.config-textarea {
		width: 100%;
		min-height: 100px;
		padding: 12px;
		font-family: monospace;
		font-size: 0.75rem;
		line-height: 1.5;
		background: var(--bg-primary, var(--color-bg-primary));
		border: 1px solid var(--border, var(--color-border));
		color: var(--text-primary, var(--color-text-primary));
		resize: vertical;
	}

	.vpn-paste-input {
		min-height: 100px;
		border-radius: 8px;
		margin-bottom: 0;
	}

	.config-textarea:focus {
		outline: none;
		border-color: var(--accent, var(--color-accent));
	}

	.config-textarea::placeholder {
		color: var(--text-muted, var(--color-text-muted));
	}

	.link-error {
		font-size: 0.75rem;
		color: var(--error, var(--color-error));
		margin: 8px 0 0;
		padding: 0 2px;
	}
</style>
