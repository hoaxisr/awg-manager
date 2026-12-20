<script lang="ts">
	import { m } from '$lib/i18n';
	import type { XrayEndpointConfig, XHTTPPreset } from '$lib/types';
	import { VLESS_PRESET_LABELS, getVlessPresetLabel } from './external-access/connectionLabels';
	import { coerceXHTTPTuningForMode, createDefaultTuning } from './xrayEndpointModel';
	import { Dropdown, Input, RadioGroup, Toggle } from '$lib/components/ui';

	// Профиль транспорта маршрута VLESS: пресеты XHTTP, FiniteProto v2 и
	// расширенные параметры. Правит xhttp_tuning/mode переданного маршрута.
	interface Props {
		endpoint: XrayEndpointConfig;
		showAdvanced: boolean;
	}

	let { endpoint = $bindable(), showAdvanced = $bindable(false) }: Props = $props();
	let currentMode = $derived(endpoint.mode || 'packet-up');

	type Profile = XHTTPPreset | 'finiteproto';
	const presets: XHTTPPreset[] = ['live_low_latency', 'cdn_get', 'balanced'];
	const profile = $derived<Profile>(
		endpoint.mode === 'finiteproto' ? 'finiteproto' : ((endpoint.xhttp_tuning?.preset as XHTTPPreset) ?? 'custom'),
	);
	const profileOptions = $derived([
		...presets.map((p) => ({ value: p as Profile, label: VLESS_PRESET_LABELS[p].title })),
		{ value: 'finiteproto' as Profile, label: m.servers_xray_tr_fp_title() },
		{ value: 'custom' as Profile, label: VLESS_PRESET_LABELS.custom.title },
	]);
	const profileHelp = $derived(
		[
			...presets.map((p) => `${VLESS_PRESET_LABELS[p].title} — ${VLESS_PRESET_LABELS[p].description}.`),
			`${m.servers_xray_tr_fp_title()} — ${m.servers_xray_tr_fp_desc()}.`,
			`${VLESS_PRESET_LABELS.custom.title} — ${VLESS_PRESET_LABELS.custom.description}.`,
		].join(' '),
	);
	const chunkOptions = $derived([
		{ value: '65536', label: m.servers_xray_tr_chunk64(), desc: m.servers_xray_tr_chunk64_desc() },
		{ value: '131072', label: m.servers_xray_tr_chunk128(), desc: m.servers_xray_tr_chunk128_desc() },
		{ value: '262144', label: m.servers_xray_tr_chunk256(), desc: m.servers_xray_tr_chunk256_desc() },
	]);
	const waysOptions = $derived([
		{ value: '1', label: m.servers_xray_tr_ways1(), desc: m.servers_xray_tr_ways1_desc() },
		{ value: '2', label: m.servers_xray_tr_ways2(), desc: m.servers_xray_tr_ways2_desc() },
		{ value: '3', label: m.servers_xray_tr_ways3(), desc: m.servers_xray_tr_ways3_desc() },
		{ value: '4', label: m.servers_xray_tr_ways4(), desc: m.servers_xray_tr_ways4_desc() },
	]);
	const optionsHelp = (opts: { label: string; desc: string }[]) => opts.map((o) => `${o.label} — ${o.desc}`).join(' ');
	const uplinkOptions = $derived([
		{ value: 'POST', label: m.servers_xray_tr_uplink_post() },
		...(currentMode === 'packet-up' ? [{ value: 'GET', label: m.servers_xray_tr_uplink_get() }] : []),
	]);

	function selectProfile(p: Profile): void {
		if (p === 'finiteproto') {
			endpoint.mode = 'finiteproto';
			endpoint.uplink_method = 'POST';
			if (endpoint.xhttp_tuning) {
				if (!endpoint.xhttp_tuning.fp_chunk_bytes) endpoint.xhttp_tuning.fp_chunk_bytes = 131072;
				if (!endpoint.xhttp_tuning.fp_max_ways) endpoint.xhttp_tuning.fp_max_ways = 1;
			}
			showAdvanced = false;
			return;
		}
		selectEndpointPreset(p);
		if (p === 'custom') showAdvanced = true;
	}

	function setUplink(v: string): void {
		if (!endpoint.xhttp_tuning) return;
		endpoint.xhttp_tuning.uplink_method = v;
		coerceXHTTPTuningForMode(endpoint);
		endpoint.uplink_method = endpoint.xhttp_tuning.uplink_method;
	}

	function selectEndpointPreset(preset: XHTTPPreset) {
		if (preset === 'cdn_get') {
			endpoint.mode = 'packet-up';
		} else if (endpoint.mode === 'finiteproto') {
			endpoint.mode = 'packet-up';
		}
		if (!endpoint.xhttp_tuning) {
			endpoint.xhttp_tuning = createDefaultTuning(preset);
			endpoint.uplink_method = endpoint.xhttp_tuning.uplink_method;
			coerceXHTTPTuningForMode(endpoint);
			return;
		}
		const t = endpoint.xhttp_tuning;
		t.preset = preset;
		if (preset === 'live_low_latency') {
			t.uplink_method = 'POST';
			t.min_posts_interval_ms = '';
			t.max_buffered_posts = 1000;
			t.sc_max_each_post_bytes = 1000000;
			t.stream_up_server_secs = '';
			t.stream_path_suffix = '';
			t.enable_xmux = false;
			t.x_padding_bytes = '100-500';
		} else if (preset === 'cdn_get') {
			t.uplink_method = 'GET';
			t.min_posts_interval_ms = '5-10';
			t.max_buffered_posts = 200;
			t.sc_max_each_post_bytes = 65536;
			t.stream_up_server_secs = '20-80';
			t.stream_path_suffix = '';
			t.enable_xmux = false;
			t.x_padding_bytes = '100-500';
		} else if (preset === 'balanced') {
			t.uplink_method = 'POST';
			t.min_posts_interval_ms = '';
			t.max_buffered_posts = 1000;
			t.sc_max_each_post_bytes = 1000000;
			t.stream_up_server_secs = '20-80';
			t.stream_path_suffix = '';
			t.enable_xmux = true;
			t.x_padding_bytes = '100-500';
		}
		endpoint.uplink_method = t.uplink_method;
		coerceXHTTPTuningForMode(endpoint);
	}
</script>

{#if endpoint.xhttp_tuning}
	{@const t = endpoint.xhttp_tuning}
	<div class="kv-row">
		<span class="kv-label">{m.servers_vless_col_transport()}</span>
		<span class="kv-value kv-mono">
			{#if endpoint.mode === 'finiteproto'}
				{m.servers_xray_fp_badge({ kb: Math.round((t.fp_chunk_bytes || 131072) / 1024), ways: t.fp_max_ways || 1 })}
			{:else}
				{getVlessPresetLabel(t.preset)} · {t.uplink_method}
			{/if}
		</span>
	</div>
	<RadioGroup
		label={m.servers_xray_tr_title()}
		help={profileHelp}
		name="xray-tr-profile"
		value={profile}
		options={profileOptions}
		onchange={selectProfile}
	/>

	{#if endpoint.mode === 'finiteproto'}
		<RadioGroup
			label={m.servers_xray_tr_chunk_label()}
			help={`${m.servers_xray_tr_fp_perf_sub()}. ${optionsHelp(chunkOptions)}`}
			name="xray-tr-chunk"
			value={String(t.fp_chunk_bytes || 131072)}
			options={chunkOptions}
			onchange={(v) => (t.fp_chunk_bytes = Number(v))}
		/>
		<RadioGroup
			label={m.servers_xray_tr_ways_label()}
			help={optionsHelp(waysOptions)}
			name="xray-tr-ways"
			value={String(t.fp_max_ways || 1)}
			options={waysOptions}
			onchange={(v) => (t.fp_max_ways = Number(v))}
		/>
		<div class="kv-row">
			<span class="kv-value kv-mono">
				{m.servers_xray_tr_fp_summary({ kb: Math.round((t.fp_chunk_bytes || 131072) / 1024), bytes: t.fp_chunk_bytes || 131072, ways: t.fp_max_ways || 1 })}
			</span>
		</div>
	{:else if t.preset === 'custom'}
		<Dropdown label={m.servers_xray_tr_uplink_label()} value={t.uplink_method} options={uplinkOptions} fullWidth onchange={setUplink} />
		<Input
			label={m.servers_xray_tr_interval_label()}
			id="xray-tr-interval"
			placeholder={m.servers_xray_tr_interval_placeholder()}
			spellcheck={false}
			fullWidth
			bind:value={t.min_posts_interval_ms}
		/>
		<Toggle label={m.servers_xray_tr_xmux_label()} checked={t.enable_xmux} onchange={(v) => (t.enable_xmux = v)} />
		<Input
			label={m.servers_xray_tr_padding_label()}
			id="xray-tr-padding"
			placeholder="100-500"
			spellcheck={false}
			fullWidth
			bind:value={t.x_padding_bytes}
		/>
	{:else}
		<div class="kv-links">
			<button type="button" class="kv-link" aria-expanded={showAdvanced} onclick={() => (showAdvanced = !showAdvanced)}>
				{m.servers_xray_tr_advanced()}
			</button>
		</div>
		{#if showAdvanced}
			<div class="kv-row">
				<span class="kv-label">{m.servers_xray_tr_uplink_label()}</span>
				<span class="kv-value kv-mono">{t.uplink_method} ({currentMode})</span>
			</div>
			<div class="kv-row">
				<span class="kv-label">{m.servers_xray_tr_interval_label()}</span>
				<span class="kv-value kv-mono">
					{t.min_posts_interval_ms ? m.servers_xray_tr_interval_ms({ ms: t.min_posts_interval_ms }) : m.servers_xray_tr_no_delay()}
				</span>
			</div>
			<div class="kv-row">
				<span class="kv-label">{m.servers_xray_tr_xmux_label()}</span>
				<span class="kv-value">{t.enable_xmux ? m.servers_xray_tr_xmux_on() : m.servers_xray_tr_xmux_off()}</span>
			</div>
			<div class="kv-row">
				<span class="kv-label">{m.servers_xray_tr_padding_label()}</span>
				<span class="kv-value kv-mono">
					{m.servers_xray_tr_padding_val({ bytes: t.x_padding_bytes || '100-500', header: t.x_padding_header || 'Referer' })}
				</span>
			</div>
		{/if}
	{/if}
{/if}
