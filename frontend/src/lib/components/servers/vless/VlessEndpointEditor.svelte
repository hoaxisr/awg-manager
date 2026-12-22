<script lang="ts">
	// Окно точки входа VLESS (широкое): слева способ и адрес, справа транспорт
	// (XHTTP или Reality). Черновик и «сохранённое» — с момента открытия: новые
	// данные из SSE поля не перетирают. Точки CDN/KeenDNS пишутся в свежий список
	// конфига, Reality — своим запросом.
	import { onMount, untrack } from 'svelte';
	import { api } from '$lib/api/client';
	import { m, uiText, type UiText } from '$lib/i18n';
	import { notifications } from '$lib/stores/notifications';
	import { LoadError, LoadingSpinner, SaveError } from '$lib/components/layout';
	import { Button, Dropdown, EditorShell, Input, RadioGroup } from '$lib/components/ui';
	import type { XrayEndpointConfig, XHTTPPreset } from '$lib/types';
	import type { XrayRealityState, XrayRealityTransport, XrayRealityUpdate } from '$lib/types/xray';
	import type { KeenDNSDiscovery } from '$lib/types/serverWizard';
	import RealityFields from '../reality/RealityFields.svelte';
	import XrayEndpointTransport from '../XrayEndpointTransport.svelte';
	import PortField from '../PortField.svelte';
	import { isValidPort } from '../portValidation';
	import {
		coerceXHTTPTuningForMode,
		createDefaultTuning,
		endpointSchemeLabel,
		getEndpointScheme,
		modeOnSchemeSwitch,
		realityDestHost,
		realityDestIsIp,
		type EndpointScheme,
	} from '../xrayEndpointModel';
	import VlessRealityKeys from './VlessRealityKeys.svelte';
	import { writeVlessEndpoints, type VlessEndpointContext, type VlessEndpointTarget } from './vlessData';

	interface Props {
		target: VlessEndpointTarget;
		context: VlessEndpointContext;
		onclose: () => void;
		/** Сохранено (или перевыпущены ключи Reality) — владелец перечитывает данные. */
		onsaved: () => void;
	}

	let { target, context, onclose, onsaved }: Props = $props();

	// Всё — с момента открытия окна.
	const opened = untrack(() => ({ target, context }));
	const { config, tuning, keendnsDiscovery } = opened.context;
	const editReality = opened.target.kind === 'reality';
	const openedEndpoint = opened.target.kind === 'endpoint' ? opened.target.endpoint : null;
	const editingId = openedEndpoint?.id ?? null;

	// Имена точек по умолчанию — данные на роутере (сохраняются в конфиг,
	// правятся пользователем), поэтому фиксированы и не зависят от языка UI:
	// смена способа переименовывает точку, только пока имя — одно из стандартных.
	const nameCdn = () => 'Через CDN';
	const nameKeendnsPublic = () => 'KeenDNS (Белый IP)';
	const nameKeendnsCloud = () => 'KeenDNS (Серый IP / Облако)';
	const nameKeendnsLegacy = () => 'KeenDNS (Белый / Серый IP)';

	function keendnsPublication(d: KeenDNSDiscovery | null): string {
		return d?.publications?.find((p) => p.compatible && !p.fqdn.toLowerCase().startsWith('tg.'))?.fqdn || '';
	}

	function newEndpoint(): XrayEndpointConfig {
		const pub = keendnsPublication(keendnsDiscovery) || (keendnsDiscovery?.domain ? `vless.${keendnsDiscovery.domain}` : '');
		const ep: XrayEndpointConfig = {
			id: `ep-${Date.now().toString(36)}`,
			name: nameKeendnsPublic(),
			enabled: true,
			connection_way: 'direct',
			origin_type: 'public_address',
			public_domain: pub,
			public_port: 443,
			origin_host: '',
			origin_scheme: 'https',
			origin_port: 443,
			path: config.path || '/cdn-bridge/',
			transport: 'xhttp',
			mode: 'stream-one',
			uplink_method: 'POST',
			xhttp_tuning: tuning ? $state.snapshot(tuning) : createDefaultTuning('live_low_latency'),
		};
		coerceXHTTPTuningForMode(ep);
		return ep;
	}

	function editedEndpoint(src: XrayEndpointConfig): XrayEndpointConfig {
		const ep = $state.snapshot(src) as XrayEndpointConfig;
		if (!ep.public_port) ep.public_port = config.public_port || 443;
		if (!ep.path) ep.path = config.path || '/cdn-bridge/';
		if (!ep.transport) ep.transport = config.transport || 'xhttp';
		if (!ep.mode) ep.mode = config.mode || 'packet-up';
		const t =
			ep.xhttp_tuning ??
			(tuning
				? $state.snapshot(tuning)
				: createDefaultTuning((ep.uplink_method === 'GET' ? 'cdn_get' : 'live_low_latency') as XHTTPPreset));
		if (!t.fp_chunk_bytes) t.fp_chunk_bytes = 131072;
		if (!t.fp_max_ways) t.fp_max_ways = 1;
		ep.xhttp_tuning = t;
		coerceXHTTPTuningForMode(ep);
		return ep;
	}

	interface RealityForm {
		port: number;
		transport: XrayRealityTransport;
		dest: string;
		serverName: string;
		publicHost: string;
	}

	function realityForm(rs: XrayRealityState | null): RealityForm {
		const s = rs?.settings;
		return {
			port: s?.public_key ? s.port : rs?.suggested_port || s?.port || 2053,
			transport: s?.transport || 'tcp',
			dest: s?.dest || 'www.microsoft.com:443',
			serverName: s?.server_names?.[0] || '',
			publicHost: s?.public_host || '',
		};
	}

	let realityState = $state<XrayRealityState | null>(opened.context.realityState);
	let scheme = $state<EndpointScheme>(
		editReality ? 'reality' : openedEndpoint ? getEndpointScheme(openedEndpoint) : 'keendns_public',
	);
	let draft = $state<XrayEndpointConfig>(openedEndpoint ? editedEndpoint(openedEndpoint) : newEndpoint());
	// С чем сравнивать при сохранении: пишутся только поля, изменённые в окне.
	const openedDraft = untrack(() => $state.snapshot(draft) as XrayEndpointConfig);
	let rf = $state<RealityForm>(realityForm(opened.context.realityState));
	let showAdvanced = $state(untrack(() => draft.xhttp_tuning?.preset === 'custom'));

	// «Без правок» — состояние формы при открытии; Reality, дочитанный позже,
	// двигает и его, если форму Reality ещё не трогали.
	const snapshot = () => JSON.stringify({ scheme, draft: $state.snapshot(draft), rf: $state.snapshot(rf) });
	let pristine = $state(untrack(snapshot));
	const dirty = $derived(snapshot() !== pristine);

	let realityLoadError = $state.raw<unknown>(null);
	// Без ответа роутера не отличить правку Reality от добавления: форма и «Сохранить» ждут его.
	const realityUnread = $derived(scheme === 'reality' && !realityState);

	async function loadReality(): Promise<void> {
		realityLoadError = null;
		try {
			applyFreshReality(await api.getXrayReality(editReality));
		} catch (e) {
			realityLoadError = e;
		}
	}

	onMount(() => {
		if (!realityState) void loadReality();
	});

	function applyFreshReality(fresh: XrayRealityState): void {
		realityState = fresh;
		const before = JSON.parse(pristine);
		if (JSON.stringify($state.snapshot(rf)) !== JSON.stringify(before.rf)) return;
		rf = realityForm(fresh);
		pristine = JSON.stringify({ ...before, rf: $state.snapshot(rf) });
	}

	function selectScheme(next: EndpointScheme): void {
		scheme = next;
		if (next === 'reality') return;
		const pub = keendnsPublication(keendnsDiscovery);
		const ep = draft;
		if (next === 'cdn') {
			ep.mode = modeOnSchemeSwitch(ep.mode, ep.connection_way, 'external_https');
			ep.connection_way = 'external_https';
			if (!ep.origin_host && pub) ep.origin_host = pub;
			if (!ep.name || ep.name.startsWith('KeenDNS')) ep.name = nameCdn();
			return;
		}
		const cloud = next === 'keendns_cloud';
		ep.mode = modeOnSchemeSwitch(ep.mode, ep.connection_way, 'direct');
		ep.connection_way = 'direct';
		ep.origin_type = cloud ? 'cloud_address' : 'public_address';
		coerceXHTTPTuningForMode(ep);
		if (!ep.public_domain && pub) ep.public_domain = pub;
		const standard = [nameCdn(), nameKeendnsLegacy(), cloud ? nameKeendnsPublic() : nameKeendnsCloud()];
		if (!ep.name || standard.includes(ep.name)) ep.name = cloud ? nameKeendnsCloud() : nameKeendnsPublic();
	}

	const schemeOptions = $derived(
		(['keendns_public', 'keendns_cloud', 'cdn', 'reality'] as const).map((s) => ({ value: s, label: endpointSchemeLabel(s) })),
	);
	const schemeHelp = $derived(
		[
			`${endpointSchemeLabel('keendns_public')} — ${m.servers_xray_scheme_keendns_public_desc()}.`,
			`${endpointSchemeLabel('keendns_cloud')} — ${m.servers_xray_scheme_keendns_cloud_desc()}.`,
			`${endpointSchemeLabel('cdn')} — ${m.servers_xray_scheme_cdn_desc()}.`,
			`${endpointSchemeLabel('reality')} — ${m.servers_xray_scheme_reality_desc({ port: rf.port || 2053 })}. ${m.servers_xray_needs_white_ip()}.`,
		].join(' '),
	);

	const isCdn = $derived(draft.connection_way === 'external_https');
	const publications = $derived(keendnsDiscovery?.publications ?? []);
	const pickOptions = $derived(publications.map((p) => ({ value: p.fqdn, label: p.fqdn })));
	const modeOptions = [
		{ value: 'packet-up', label: 'packet-up (XHTTP)' },
		{ value: 'stream-up', label: 'stream-up (XHTTP)' },
		{ value: 'stream-one', label: 'stream-one (XHTTP)' },
		{ value: 'auto', label: 'auto (XHTTP)' },
		{ value: 'finiteproto', label: 'finiteproto (FiniteProto v2)' },
	];

	function setMode(v: string): void {
		draft.mode = v;
		if (v === 'finiteproto') draft.uplink_method = 'POST';
		else coerceXHTTPTuningForMode(draft);
	}

	const title = $derived(
		editReality
			? m.servers_vless_ep_title_edit({ name: m.servers_xray_reality_row_name() })
			: openedEndpoint
				? m.servers_vless_ep_title_edit({ name: openedEndpoint.name || openedEndpoint.public_domain || '' })
				: m.servers_vless_ep_title_new(),
	);

	let busy = $state(false);
	let keysBusy = $state(false);
	let saveError = $state.raw<unknown>(null);
	let domainError = $state<UiText>('');
	let realityError = $state<UiText>('');

	// Правка поля снимает прежнюю ошибку сохранения.
	$effect(() => {
		snapshot();
		untrack(() => (saveError = null));
	});

	async function save(): Promise<void> {
		if (busy) return;
		saveError = null;
		domainError = realityError = '';
		// Правка без изменений — просто закрыть. Добавление (новая точка, Reality
		// без ключей) и без правок создаёт запись с умолчаниями формы.
		if (!dirty && (scheme === 'reality' ? !addingReality() : editingId !== null)) {
			onclose();
			return;
		}
		if (scheme === 'reality') await saveReality();
		else await saveEndpoint();
	}

	async function saveReality(): Promise<void> {
		const port = Number(rf.port);
		if (!Number.isInteger(port) || port < 1024 || port > 65535) {
			realityError = () => m.servers_xray_ep_port_range();
			return;
		}
		const dest = rf.dest.trim();
		if (!dest) {
			realityError = () => m.servers_xray_ep_dest_required();
			return;
		}
		// Reality выбран в окне другой точки — это «добавить/включить», а не правка:
		// вся форма и enabled, даже если ключи уже есть.
		const adding = addingReality() || !editReality;
		const sn = rf.serverName.trim();
		if (!sn && realityDestIsIp(dest)) {
			realityError = () => m.servers_xray_reality_sni_required_ip();
			return;
		}
		const publicHost = rf.publicHost.trim();
		// Добавление — вся форма и включение. Правка — только изменённое:
		// enabled не трогаем (выключенный Reality так и остаётся выключенным),
		// без server_names бэкенд сам выводит SNI из нового dest.
		let body: XrayRealityUpdate = {
			enabled: true,
			port,
			transport: rf.transport,
			dest,
			server_names: sn ? [sn] : [realityDestHost(dest)],
			public_host: publicHost,
		};
		if (!adding) {
			const was = (JSON.parse(pristine) as { rf: RealityForm }).rf;
			body = {};
			if (port !== Number(was.port)) body.port = port;
			if (rf.transport !== was.transport) body.transport = rf.transport;
			if (dest !== was.dest.trim()) body.dest = dest;
			// При смене сайта SNI шлётся всегда: пустой — бэкенд выведет из нового
			// сайта, свой — сохранится (без него бэкенд молча заменил бы его).
			if (body.dest !== undefined || sn !== was.serverName.trim()) body.server_names = sn ? [sn] : [];
			if (publicHost !== was.publicHost.trim()) body.public_host = publicHost;
			if (Object.keys(body).length === 0) {
				onclose();
				return;
			}
		}
		busy = true;
		try {
			await api.updateXrayReality(body);
			// «Добавлен» — только если Reality и правда не работал; иначе это сохранение.
			const wasOn = Boolean(realityState?.settings?.enabled);
			notifications.success(adding && !wasOn ? m.servers_xray_reality_added() : m.servers_xray_reality_saved());
			onsaved();
			onclose();
		} catch (e) {
			saveError = e;
		} finally {
			busy = false;
		}
	}

	function addingReality(): boolean {
		return !realityState?.settings?.public_key;
	}

	function cleanEndpoint(ep: XrayEndpointConfig): XrayEndpointConfig {
		const domain = (ep.public_domain || '').trim();
		return {
			...ep,
			public_domain: domain,
			name: (ep.name || '').trim() || domain,
			public_port: ep.public_port || 443,
			path: (ep.path || '').trim() || '/cdn-bridge/',
			uplink_method: ep.xhttp_tuning?.uplink_method || ep.uplink_method || 'POST',
		};
	}

	async function saveEndpoint(): Promise<void> {
		const domain = (draft.public_domain || '').trim();
		if (!domain) {
			domainError = () => m.servers_xray_ep_domain_required();
			return;
		}
		// Негодный порт — ошибка видна в поле, запроса нет (а не молча 443).
		if (!isValidPort(draft.public_port)) return;
		busy = true;
		try {
			const ep = $state.snapshot(draft) as XrayEndpointConfig;
			coerceXHTTPTuningForMode(ep);
			const clean = cleanEndpoint(ep);
			// Правка ложится поверх свежей записи только изменёнными полями —
			// иначе снимок с открытия откатил бы enabled и прочее, сменённое
			// в другом окне, и записал бы умолчания, которых пользователь не выбирал.
			const was = cleanEndpoint(openedDraft);
			const changed = Object.fromEntries(
				Object.entries(clean).filter(([k, v]) => JSON.stringify(v) !== JSON.stringify(was[k as keyof XrayEndpointConfig])),
			) as Partial<XrayEndpointConfig>;
			await writeVlessEndpoints((list) => {
				if (!editingId) return [...list, clean];
				const idx = list.findIndex((e) => e.id === editingId);
				if (idx < 0) throw new Error(m.servers_vless_ep_gone());
				list[idx] = { ...list[idx], ...changed };
				return list;
			});
			notifications.success(editingId ? m.servers_xray_route_updated() : m.servers_xray_route_added());
			onsaved();
			onclose();
		} catch (e) {
			saveError = e;
		} finally {
			busy = false;
		}
	}
</script>

<EditorShell {title} description={m.servers_xray_ep_intro()} {dirty} locked={busy || keysBusy} {onclose} aside={transportGroup}>
	<h3 class="editor-group-title">{m.servers_vless_ep_group_main()}</h3>
	<RadioGroup
		label={m.servers_vless_col_scheme()}
		help={schemeHelp}
		name="vless-ep-scheme"
		value={scheme}
		options={schemeOptions}
		onchange={selectScheme}
	/>

	{#if scheme === 'reality'}
		{#if editingId}
			<p class="field-callout-warn">
				{m.servers_xray_ep_reality_parallel({ name: openedEndpoint?.name || openedEndpoint?.public_domain || '' })}
			</p>
		{/if}
		{#if realityLoadError}
			<LoadError title={m.servers_ext_published_reality_load_error()} error={realityLoadError} onretry={loadReality} />
		{:else if realityUnread}
			<LoadingSpinner size="sm" message={m.common_loading()} />
		{:else}
			<RealityFields
				rs={realityState}
				dispatcherPort={config.dispatcher_port || 9009}
				bind:port={rf.port}
				bind:transport={rf.transport}
				bind:dest={rf.dest}
				bind:serverName={rf.serverName}
				bind:publicHost={rf.publicHost}
				showTransport={false}
				surface="modal"
				onrefreshed={(fresh) => (realityState = fresh)}
			/>
		{/if}
		{#if realityError}
			<p class="field-callout-warn">{uiText(realityError)}</p>
		{/if}
	{:else}
		<Input
			label={m.servers_vless_ep_name()}
			id="vless-ep-name"
			placeholder={m.servers_xray_ep_name_placeholder()}
			fullWidth
			bind:value={draft.name}
		/>
		<Input
			label={isCdn ? m.servers_vless_ep_domain_cdn() : m.servers_vless_ep_domain_keendns()}
			id="vless-ep-domain"
			placeholder={isCdn ? 'cdn.example.ru' : 'vless.example.keenetic.pro'}
			spellcheck={false}
			autocomplete="off"
			error={uiText(domainError)}
			fullWidth
			bind:value={draft.public_domain}
		/>
		{#if isCdn}
			<Input
				label={m.servers_vless_ep_origin()}
				id="vless-ep-origin"
				placeholder="vless.example.keenetic.pro"
				spellcheck={false}
				autocomplete="off"
				fullWidth
				bind:value={draft.origin_host}
			/>
		{/if}
		{#if pickOptions.length}
			<Dropdown
				label={isCdn ? m.servers_vless_ep_pick_origin() : m.servers_vless_ep_pick_keendns()}
				placeholder={m.servers_vless_ep_pick_placeholder()}
				value={(isCdn ? draft.origin_host : draft.public_domain) ?? ''}
				options={pickOptions}
				fullWidth
				onchange={(v) => {
					if (isCdn) draft.origin_host = v;
					else draft.public_domain = v;
				}}
			/>
		{/if}
		{#if isCdn}
			<div class="kv-row">
				<span class="kv-label">{m.servers_vless_ep_cdn_params()}</span>
				<span class="kv-value kv-mono">
					{m.servers_xray_ep_cdn_params({
						origin: draft.origin_host || m.servers_xray_ep_keendns_placeholder(),
						path: (draft.path || '/cdn-bridge/').replace(/\/+$/, ''),
					})}
				</span>
			</div>
		{/if}
		<div class="vless-grid">
			<Input label={m.servers_vless_ep_path()} id="vless-ep-path" placeholder="/cdn-bridge/" spellcheck={false} fullWidth bind:value={draft.path} />
			<PortField label={m.servers_vless_ep_port()} id="vless-ep-port" placeholder="443" bind:value={draft.public_port} />
		</div>
	{/if}

	<SaveError error={saveError} />

	{#snippet actions(cancel)}
		<Button variant="primary" onclick={save} loading={busy} disabled={realityUnread}>{m.common_save()}</Button>
		<Button variant="ghost" disabled={busy} onclick={cancel}>{m.common_cancel()}</Button>
	{/snippet}
</EditorShell>

{#snippet transportGroup()}
	<h3 class="editor-group-title">{m.servers_vless_ep_group_transport()}</h3>
	{#if scheme === 'reality'}
		<RadioGroup
			label={m.servers_xray_reality_transport()}
			help={`${m.servers_xray_reality_tcp_fast_desc()} ${m.servers_xray_reality_xhttp_h2_desc()}`}
			name="vless-ep-reality-transport"
			value={rf.transport}
			options={[
				{ value: 'tcp' as const, label: m.servers_xray_reality_tcp_title() },
				{ value: 'xhttp' as const, label: 'XHTTP (stream-one)' },
			]}
			onchange={(v) => (rf.transport = v)}
		/>
		<VlessRealityKeys
			{realityState}
			onbusy={(b) => (keysBusy = b)}
			onchanged={(fresh) => {
				realityState = fresh;
				onsaved();
			}}
		/>
	{:else}
		<Dropdown
			label={m.servers_vless_ep_mode()}
			help={m.servers_xray_tr_mode_hint()}
			value={draft.mode}
			options={modeOptions}
			fullWidth
			onchange={setMode}
		/>
		{#if draft.connection_way === 'direct' && (draft.mode === 'stream-one' || draft.mode === 'stream-up')}
			<p class="field-callout-warn">{m.servers_xray_tr_mode_hint_nginx()}</p>
		{/if}
		{#if draft.mode === 'stream-up'}
			<p class="field-callout-warn">{m.servers_xray_tr_mode_hint_stream_up()}</p>
		{/if}
		<XrayEndpointTransport bind:endpoint={draft} bind:showAdvanced />
	{/if}
{/snippet}

<style>
	.vless-grid {
		display: grid;
		grid-template-columns: repeat(2, minmax(0, 1fr));
		gap: 12px;
	}
	@media (max-width: 760px) {
		.vless-grid {
			grid-template-columns: minmax(0, 1fr);
		}
	}
</style>
