<script lang="ts">
	// Группа «Диагностика» окна настроек Telegram: состояние настройки, процесса,
	// доступности, портов и выхода плюс проверки (без автозапуска).
	import { m } from '$lib/i18n';
	import { lastServerVerification } from '$lib/stores/serverVerification';
	import type { TgWebProxyConfig, TgWebProxyStatus } from '$lib/types';
	import ConnectionChecks from '../wizard/ConnectionChecks.svelte';
	import { computeConfigFingerprint } from '../external-access/externalAccessModel';
	import { egressSummary, type EgressChoice } from '../telegram-proxy/tgProxyModel';

	interface Props {
		status: TgWebProxyStatus;
		/** Сохранённый конфиг; null — ещё не прочитан. */
		config: TgWebProxyConfig | null;
		egressOptions: EgressChoice[];
	}

	let { status, config, egressOptions }: Props = $props();

	const report = $derived($lastServerVerification.tgwebproxy ?? null);
	const reachText = $derived.by(() => {
		if (!report) return m.servers_tg_reach_unchecked();
		if (report.overall_status === 'ok') return m.servers_tg_reach_ok();
		if (report.overall_status === 'warning') return m.servers_tg_reach_warning();
		return m.servers_tg_reach_failed();
	});
	const processText = $derived(
		status.running
			? m.servers_tg_process_running()
			: status.direct_online || status.webproxy_online
				? m.servers_tg_process_partial()
				: m.servers_tg_process_stopped(),
	);
	const directPort = $derived(config?.direct_port || 8443);
	const listenPort = $derived(config?.listen_port || 8085);
	const upstreamText = $derived(
		status.upstream_status === 'ok'
			? m.servers_tg_diag_upstream_ok()
			: status.upstream_status === 'degraded'
				? m.servers_tg_diag_upstream_degraded()
				: m.servers_tg_diag_upstream_down(),
	);
	const fingerprint = $derived(
		computeConfigFingerprint({
			xrayConfig: null,
			xrayStatus: null,
			xrayTuning: null,
			tgConfig: config,
			tgStatus: status,
			dispatcherConfig: null,
		}),
	);
</script>

<h3 class="editor-group-title">{m.servers_tg_group_diagnostics()}</h3>
<div>
	<div class="kv-row">
		<span class="kv-label">{m.servers_tg_state_config()}</span>
		<span class="kv-value">
			{config ? (config.enabled ? m.servers_tg_config_enabled() : m.servers_tg_config_disabled()) : '—'}
		</span>
	</div>
	<div class="kv-row">
		<span class="kv-label">{m.servers_tg_state_process()}</span>
		<span class="kv-value">{processText}</span>
	</div>
	<div class="kv-row">
		<span class="kv-label">{m.servers_tg_state_reach()}</span>
		<span class="kv-value">{reachText}</span>
	</div>
	<div class="kv-row">
		<span class="kv-label">MTProto (:{directPort})</span>
		<span class="kv-value">
			{status.direct_online ? m.servers_tg_diag_online({ port: directPort }) : m.servers_tg_diag_off()}
		</span>
	</div>
	<div class="kv-row">
		<span class="kv-label">{m.servers_tg_diag_bridge({ port: listenPort })}</span>
		<span class="kv-value">
			{status.webproxy_online ? m.servers_tg_diag_online({ port: listenPort }) : m.servers_tg_diag_off()}
		</span>
	</div>
	<div class="kv-row">
		<span class="kv-label">{m.servers_tg_diag_core()}</span>
		<span class="kv-value">
			{status.raw_online ? m.servers_tg_diag_online({ port: 2398 }) : m.servers_tg_diag_core_off()}
		</span>
	</div>
	<div class="kv-row">
		<span class="kv-label">{m.servers_tg_diag_egress({ label: egressSummary(config, egressOptions) })}</span>
		<span class="kv-value">{upstreamText}</span>
	</div>
</div>
<ConnectionChecks kind="tgwebproxy" currentFingerprint={fingerprint} />
