<script lang="ts">
	import AmneziaConfEditor from './AmneziaConfEditor.svelte';
	import { Input } from '$lib/components/ui';
	import {
		classifyVpnLink,
		decodeVpnLink,
		isVpnLink,
		vpnLinkUnsupportedPortalReason
	} from '$lib/utils/vpnlink';
	import { phobosKind } from './phobos/detect';
	import { m, uiText, type UiText } from '$lib/i18n';
	import { failureText } from '$lib/utils/failure';

	interface Props {
		/** vpn:// ввод */
		value?: string;
		/** Распознанный .conf клиентской ссылки */
		configContent?: string;
		linkPreview?: string;
		variant?: 'page' | 'modal';
		/** Принимать и то, что разбирает PhobosWG: оно уходит дальше как есть. */
		phobos?: boolean;
		/** Клиентская vpn:// с декодированным конфигом */
		onregularconfig?: (meta: { suggestedName?: string }) => void;
	}

	let {
		value = $bindable(''),
		configContent = $bindable(''),
		linkPreview = $bindable(''),
		variant = 'page',
		phobos = false,
		onregularconfig
	}: Props = $props();

	let linkError = $state<UiText>('');

	// Разбор дешёвый и синхронный: на каждый ввод, без задержки — «Добавить» не обгонит его.
	function analyze(input: string) {
		const raw = input.trim();
		linkError = '';
		linkPreview = '';
		configContent = '';

		if (!raw) return;
		if (phobos && phobosKind(raw)) {
			configContent = raw;
			return;
		}

		if (!isVpnLink(raw)) {
			linkError = () => m.tunnel_edit_vpn_expected();
			return;
		}

		if (classifyVpnLink(raw) === 'regular') {
			try {
				const result = decodeVpnLink(raw);
				linkPreview = result.config;
				configContent = result.config;
				if (result.name) {
					onregularconfig?.({ suggestedName: result.name });
				}
			} catch (e) {
				linkError = failureText(m.tunnel_edit_vpn_decode_error(), e);
			}
			return;
		}

		// Ключ облачного портала Amnezia (Free или Premium) — не принимается.
		const portalBlock = vpnLinkUnsupportedPortalReason(raw);
		if (portalBlock) linkError = portalBlock;
	}
</script>

<Input
	rows={4}
	label={phobos ? m.tunnel_new_link_or_command() : m.tunnel_new_link_label()}
	placeholder={phobos ? m.tunnel_new_link_placeholder() : m.tunnel_edit_vpn_placeholder()}
	spellcheck={false}
	fullWidth
	bind:value
	oninput={analyze}
	error={uiText(linkError)}
/>
{#if linkPreview}
	<AmneziaConfEditor bind:value={linkPreview} variant={variant === 'modal' ? 'modal-preview' : 'preview'} readonly />
{/if}
