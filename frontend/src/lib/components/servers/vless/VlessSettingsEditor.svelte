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

	type PortKey = 'listen_port' | 'dispatcher_port';
	const PORTS: PortKey[] = ['listen_port', 'dispatcher_port'];
	// Черновик — строки полей: пустое поле не превращается молча в 0.
	const saved = untrack(() => ({ listen_port: String(config.listen_port ?? ''), dispatcher_port: String(config.dispatcher_port ?? '') }));
	let draft = $state({ ...saved });

	const changed = $derived(PORTS.filter((k) => draft[k].trim() !== saved[k]));
	const dirty = $derived(changed.length > 0);

	let busy = $state(false);
	let saveError = $state<UiText>('');
	let portErrors = $state<Partial<Record<PortKey, UiText>>>({});
	let shell = $state<{ requestClose: (then?: () => void) => void } | null>(null);

	function validPort(v: string): number | null {
		const n = Number(v.trim());
		return v.trim() !== '' && Number.isInteger(n) && n >= 1 && n <= 65535 ? n : null;
	}

	const endpoints = $derived(config.endpoints ?? []);

	async function save(): Promise<void> {
		if (busy) return;
		saveError = '';
		portErrors = {};
		if (!dirty) {
			onclose();
			return;
		}
		const patch: Partial<XrayConfig> = {};
		for (const k of changed) {
			const n = validPort(draft[k]);
			if (!draft[k].trim()) portErrors[k] = () => m.servers_port_required();
			else if (n === null) portErrors[k] = () => m.system_ports_invalid_port();
			else patch[k] = n;
		}
		if (Object.keys(portErrors).length) return;
		busy = true;
		try {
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
	bind:this={shell}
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
		error={uiText(portErrors.listen_port ?? '')}
		fullWidth
		bind:value={draft.listen_port}
	/>
	<Input
		label={m.servers_vless_dispatcher_port()}
		id="vless-dispatcher-port"
		type="number"
		min="1"
		max="65535"
		help={m.servers_vless_dispatcher_port_help()}
		error={uiText(portErrors.dispatcher_port ?? '')}
		fullWidth
		bind:value={draft.dispatcher_port}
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
		<!-- Уход из окна — с тем же вопросом о правках, что и «Отмена». -->
		<button type="button" class="kv-link" disabled={busy} onclick={() => shell?.requestClose(onopenwizard)}>
			{m.servers_xray_open_wizard()}
		</button>
		<button
			type="button"
			class="kv-link"
			disabled={busy}
			onclick={() => shell?.requestClose(() => goto('/servers/external?focus=dispatcher'))}
		>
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
	<ConnectionChecks kind="xray" currentFingerprint={fingerprint} dispatcherPort={config.dispatcher_port || 9009} />
{/snippet}
