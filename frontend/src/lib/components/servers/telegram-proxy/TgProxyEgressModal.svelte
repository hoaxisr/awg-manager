<script lang="ts">
	// Окно «Выход в интернет» Telegram: вышестоящие каналы. Монтируется при
	// открытии; черновик — с момента открытия, «Сохранить» шлёт только каналы
	// (бэкенд принимает часть настроек, остальное не трогает).
	import { untrack } from 'svelte';
	import { m, uiText, type UiText } from '$lib/i18n';
	import { api } from '$lib/api/client';
	import { notifications } from '$lib/stores/notifications';
	import type { TgWebProxyConfig, TelegramUpstream } from '$lib/types';
	import { SaveError } from '$lib/components/layout';
	import { Button, EditorShell } from '$lib/components/ui';
	import TelegramUpstreamsEditor from '../TelegramUpstreamsEditor.svelte';
	import {
		buildEditableUpstreams,
		cleanUpstreams,
		primaryDirectDevice,
		upstreamsDraftError,
		type EgressChoice,
		tgError,
	} from './tgProxyModel';

	interface Props {
		config: TgWebProxyConfig;
		egressOptions: EgressChoice[];
		currentEgressUnavailable: boolean;
		onclose: () => void;
		onsaved: () => void;
	}

	let { config, egressOptions, currentEgressUnavailable, onclose, onsaved }: Props = $props();

	const initial = untrack(() => buildEditableUpstreams(config));
	const saved = JSON.stringify(initial);
	let upstreams = $state<TelegramUpstream[]>(structuredClone(initial));
	const dirty = $derived(JSON.stringify(upstreams) !== saved);

	let busy = $state(false);
	let draftError = $state<UiText>('');
	let saveError = $state.raw<unknown>(null);

	async function save(): Promise<void> {
		if (busy) return;
		draftError = '';
		saveError = null;
		if (!dirty) {
			onclose();
			return;
		}
		const invalid = upstreamsDraftError(upstreams);
		if (invalid) {
			draftError = invalid;
			return;
		}
		busy = true;
		try {
			const clean = cleanUpstreams(upstreams);
			await api.updateTgWebProxyConfig({ upstreams: clean, upstream_device: primaryDirectDevice(clean) });
			notifications.success(m.servers_tg_egress_saved());
			onsaved();
			onclose();
		} catch (e) {
			saveError = tgError(e);
		} finally {
			busy = false;
		}
	}
</script>

<EditorShell title={m.servers_tg_egress_title()} description={m.servers_tg_egress_hint()} {dirty} locked={busy} {onclose}>
	{#if currentEgressUnavailable}
		<p class="field-callout-warn">{m.servers_tg_egress_current_unavailable()}</p>
	{/if}
	<TelegramUpstreamsEditor bind:upstreams {egressOptions} disabled={busy} />
	{#if draftError}
		<p class="field-callout-warn" role="alert">{uiText(draftError)}</p>
	{/if}
	<SaveError error={saveError} />

	{#snippet actions(cancel)}
		<Button variant="primary" onclick={save} loading={busy}>{m.common_save()}</Button>
		<Button variant="ghost" disabled={busy} onclick={cancel}>{m.common_cancel()}</Button>
	{/snippet}
</EditorShell>
