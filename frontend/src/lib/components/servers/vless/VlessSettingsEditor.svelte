<script lang="ts">
	// Окно настроек VLESS (широкое): слева «Порты» и «Сведения», справа
	// «Диагностика» — группы вместо прежних вкладок. Порты — черновик с момента
	// открытия; «Сохранить» пишет только изменённые поверх свежего конфига.
	import { untrack } from 'svelte';
	import { goto } from '$app/navigation';
	import { m, uiText, type UiText } from '$lib/i18n';
	import { notifications } from '$lib/stores/notifications';
	import { Button, EditorShell, Input } from '$lib/components/ui';
	import type { XrayConfig, XrayStatus } from '$lib/types';
	import ConnectionChecks from '../wizard/ConnectionChecks.svelte';
	import { formatDomainList } from '../external-access/externalAccessModel';
	import { writeVlessConfig } from './vlessData';

	interface Props {
		config: XrayConfig;
		status: XrayStatus | null;
		shortEgressSummary: string;
		/** Отпечаток настроек — ConnectionChecks сравнивает его с проверенным. */
		fingerprint: string;
		onopenwizard: () => void;
		onclose: () => void;
		onsaved: () => void;
	}

	let { config, status, shortEgressSummary, fingerprint, onopenwizard, onclose, onsaved }: Props = $props();

	const saved = untrack(() => ({ listen_port: config.listen_port, dispatcher_port: config.dispatcher_port }));
	let draft = $state({ ...saved });

	const changed = $derived(
		(Object.keys(saved) as (keyof typeof saved)[]).filter((k) => draft[k] !== saved[k]),
	);
	const dirty = $derived(changed.length > 0);

	let busy = $state(false);
	let saveError = $state<UiText>('');

	const endpoints = $derived(config.endpoints ?? []);

	async function save(): Promise<void> {
		if (busy) return;
		saveError = '';
		if (!dirty) {
			onclose();
			return;
		}
		busy = true;
		try {
			const patch: Partial<XrayConfig> = {};
			for (const k of changed) patch[k] = draft[k];
			await writeVlessConfig(patch);
			notifications.success(m.servers_xray_settings_saved());
			onsaved();
			onclose();
		} catch (e) {
			const error = e instanceof Error ? e.message : m.servers_xray_settings_save_failed();
			saveError = () => m.servers_vless_save_failed({ error });
		} finally {
			busy = false;
		}
	}
</script>

<EditorShell
	title={m.servers_vless_settings_title()}
	description={m.servers_vless_settings_desc()}
	{dirty}
	locked={busy}
	{onclose}
	aside={diagnostics}
>
	<h3 class="editor-group-title">{m.servers_vless_settings_ports()}</h3>
	<Input
		label={m.servers_vless_listen_port()}
		id="vless-listen-port"
		type="number"
		min="1"
		max="65535"
		help={m.servers_vless_listen_port_help()}
		fullWidth
		value={String(draft.listen_port ?? '')}
		oninput={(v) => (draft.listen_port = Number(v))}
	/>
	<Input
		label={m.servers_vless_dispatcher_port()}
		id="vless-dispatcher-port"
		type="number"
		min="1"
		max="65535"
		help={m.servers_vless_dispatcher_port_help()}
		fullWidth
		value={String(draft.dispatcher_port ?? '')}
		oninput={(v) => (draft.dispatcher_port = Number(v))}
	/>

	<h3 class="editor-group-title">{m.servers_vless_settings_info()}</h3>
	<div>
		<div class="kv-row">
			<span class="kv-label">{m.servers_xray_strip_active_routes()}</span>
			<span class="kv-value kv-mono">
				{m.servers_xray_strip_active_routes_val({
					on: endpoints.filter((e) => e.enabled).length,
					total: endpoints.length,
					domains: config.public_domain ? formatDomainList(config.public_domain) : m.servers_xray_none(),
				})}
			</span>
		</div>
		<div class="kv-row">
			<span class="kv-label">{m.servers_xray_strip_internal_route()}</span>
			<span class="kv-value kv-mono">KeenDNS / CDN → :{config.dispatcher_port || 9009} → :{config.listen_port || 9008}</span>
		</div>
		<div class="kv-row">
			<span class="kv-label">{m.servers_xray_strip_egress()}</span>
			<span class="kv-value">{shortEgressSummary}</span>
		</div>
		<div class="kv-row">
			<span class="kv-label">{m.servers_xray_strip_core()}</span>
			<span class="kv-value kv-mono">
				{status?.backend || 'awgm-xhttpd'}{status?.version ? ` (${status.version})` : ''}{status?.binary_path ? ` · ${status.binary_path}` : ''}
			</span>
		</div>
	</div>
	<div class="kv-links">
		<button type="button" class="kv-link" disabled={busy} onclick={onopenwizard}>{m.servers_xray_open_wizard()}</button>
		<button type="button" class="kv-link" disabled={busy} onclick={() => goto('/servers/external?focus=dispatcher')}>
			{m.servers_xray_incoming_connections()}
		</button>
	</div>

	{#if saveError}
		<p class="field-callout-warn" role="alert">{uiText(saveError)}</p>
	{/if}

	{#snippet actions(cancel)}
		<Button variant="primary" onclick={save} loading={busy}>{m.common_save()}</Button>
		<Button variant="ghost" disabled={busy} onclick={cancel}>{m.common_cancel()}</Button>
	{/snippet}
</EditorShell>

{#snippet diagnostics()}
	<h3 class="editor-group-title">{m.servers_vless_settings_diagnostics()}</h3>
	<ConnectionChecks kind="xray" currentFingerprint={fingerprint} />
{/snippet}
