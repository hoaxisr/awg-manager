<script lang="ts">
	import { onMount } from 'svelte';
	import { m, uiText, type UiText } from '$lib/i18n';
	import { PageContainer, PageHeader } from '$lib/components/layout';
	import { Button, Card } from '$lib/components/ui';
	import { onResourceInvalidated } from '$lib/stores/storeRegistry';
	import {
		FREEVPN_RESOURCES,
		FREEVPN_STATUS_RESOURCE,
		FIND_JUNK_HOST_PRESETS,
		FIND_JUNK_I1_PROFILES,
		SCAN_HITS_DISPLAY_LIMIT,
		applyFindJunk,
		applyTunnel,
		apiErrorText,
		awgDraftFromParams,
		boundedDisplayText,
		buildAutopilotProfile,
		buildAwgParams,
		buildExportRequest,
		buildFindJunkRequest,
		buildProtonCreateRequest,
		buildProtonRouteOptions,
		buildProtonSwapRequest,
		buildScanRequest,
		buildWarpCreateRequest,
		buildWarpSwapRequest,
		canApplyFindJunk,
		clearHistory,
		connectProton,
		defaultAwgDraft,
		defaultFindJunkFormInput,
		defaultScanFormInput,
		deleteProton,
		deleteWarpAccount,
		emptyFindJunkStatus,
		emptyProfileDraft,
		emptyScanStatus,
		exportWarpConf,
		findTargetByKey,
		formErrorText,
		getState,
		getStatus,
		getTargets,
		historyReasonText,
		importProton,
		importWarpAccount,
		licenseWarningText,
		profileDraftFromProfile,
		profileTargetSelectable,
		refreshProton,
		registerWarpAccount,
		resetStats,
		saveConfig,
		scannerFormErrorText,
		setWarpAddress,
		setWarpLicense,
		startFindJunk,
		startScan,
		stopFindJunk,
		stopScan,
		targetKey,
		visibleJunkAttempts,
		withAutoRename,
		withAwg,
		withWarpApiRoute,
		withProfileEnabled,
		withProfileMode,
		withProfileRemoved,
		withProfileUpsert,
		type AwgDraft,
		type AwgParams,
		type FindJunkFormInput,
		type FreevpnState,
		type FreevpnStatus,
		type FreevpnTargets,
		type ProfileDraft,
		type ProfileMode,
		type ProtocolKind,
		type ProtonServer,
		type ScanFormInput,
		type TargetMode,
		type WarpTokenOrigin,
	} from '$lib/modules/freevpn';

	// --- Служебный статус модуля ---
	let status = $state<FreevpnStatus | null>(null);
	let loaded = $state(false);
	let pending = $state(true);
	let loadError = $state<UiText | null>(null);
	let loadSeq = 0;

	// --- Состояние WARP, ProtonVPN, конфигурации, истории и статистики ---
	let moduleState = $state<FreevpnState | null>(null);
	let statePending = $state(true);
	let stateError = $state<UiText | null>(null);
	let stateSeq = 0;

	// --- Туннели-цели и источники обфускации (/api/m/freevpn/targets) ---
	let targetsData = $state<FreevpnTargets | null>(null);
	let targetsPending = $state(true);
	let targetsError = $state<UiText | null>(null);
	let targetsSeq = 0;

	// --- Аккаунт Cloudflare WARP ---
	let warpBusy = $state(false);
	let warpError = $state<UiText | null>(null);
	let warpRelayUrl = $state('');
	let warpIfname = $state('');
	let warpDns = $state('');
	let warpRouteDirty = $state(false);
	let warpImportRaw = $state('');
	let warpLicenseKey = $state('');
	let warpAddressInput = $state('');
	let warpConfirm = $state<'delete' | 'reissue' | null>(null);

	// --- Создание/смена WARP-туннеля и экспорт .conf ---
	let warpTunnelBusy = $state(false);
	let warpApplyError = $state<UiText | null>(null);
	let warpApplyNotice = $state<UiText | null>(null);
	let warpApplyWarnings = $state<UiText[]>([]);
	let warpCreateEndpoint = $state('');
	let warpCreateName = $state('');
	let warpCreateMode = $state<TargetMode>('kernel');
	let warpCreateProtocol = $state<ProtocolKind>('awg');
	let warpCreateAddress = $state('');
	let warpCreateColo = $state('');
	let warpCreateObfKey = $state('');
	let warpCreateAutopilot = $state(false);
	let warpCreateReuse = $state(false);
	let warpSwapTargetKey = $state('');
	let warpSwapEndpoint = $state('');
	let warpSwapColo = $state('');
	let warpSwapProtocol = $state<ProtocolKind>('awg');
	let warpSwapObfKey = $state('');
	let warpExportBusy = $state(false);
	let warpExportError = $state<UiText | null>(null);
	let warpExportNotice = $state<UiText | null>(null);
	let warpExportTargetKey = $state('');
	let warpExportEndpoint = $state('');
	let warpExportColo = $state('');
	let warpExportProtocol = $state<ProtocolKind>('awg');

	// --- Аккаунт ProtonVPN и его серверы ---
	let protonAccBusy = $state(false);
	let protonAccError = $state<UiText | null>(null);
	let protonAccIfname = $state('');
	let protonAccDns = $state('');
	let protonAccImportRaw = $state('');
	let protonAccConfirmDelete = $state(false);
	let protonTunnelBusy = $state(false);
	let protonTunnelError = $state<UiText | null>(null);
	let protonTunnelNotice = $state<UiText | null>(null);
	let protonTunnelWarnings = $state<UiText[]>([]);
	let protonCreateMode = $state<TargetMode>('native');
	let protonCreateAutopilot = $state(true);

	// --- Сканер WARP и find-junk ---
	let scanForm = $state<ScanFormInput>(defaultScanFormInput());
	let junkForm = $state<FindJunkFormInput>(defaultFindJunkFormInput());
	let scanBusy = $state(false);
	let scanError = $state<UiText | null>(null);
	let scanNotice = $state<UiText | null>(null);
	let junkBusy = $state(false);
	let junkError = $state<UiText | null>(null);
	let junkNotice = $state<UiText | null>(null);
	let junkApplyBusy = $state(false);

	// --- Обфускация AmneziaWG и профили автопилота ---
	let awgDraft = $state<AwgDraft>(defaultAwgDraft());
	let awgDirty = $state(false);
	let configSaving = $state(false);
	let configError = $state<UiText | null>(null);
	let configNotice = $state<UiText | null>(null);
	let profileBusy = $state(false);
	let profilesError = $state<UiText | null>(null);
	let profilesNotice = $state<UiText | null>(null);
	let profileFormOpen = $state(false);
	let editingProfileIndex = $state<number | null>(null);
	let profileDraft = $state<ProfileDraft>(emptyProfileDraft([]));
	let profileFormError = $state<UiText | null>(null);
	let profileConfirmDeleteId = $state<string | null>(null);

	// --- История переключений и статистика ---
	let historyBusy = $state(false);
	let historyError = $state<UiText | null>(null);
	let historyNotice = $state<UiText | null>(null);
	let historyConfirm = $state(false);
	let statsBusy = $state(false);
	let statsError = $state<UiText | null>(null);
	let statsNotice = $state<UiText | null>(null);
	let statsConfirm = $state(false);

	const account = $derived(moduleState?.account ?? null);
	const protonAccount = $derived(moduleState?.proton ?? null);
	const protonServers = $derived(protonAccount?.servers ?? []);
	const config = $derived(moduleState?.config ?? null);
	const profiles = $derived(config?.profiles ?? []);
	const targets = $derived(targetsData?.targets ?? []);
	const obfuscationSources = $derived(targetsData?.obfuscationSources ?? []);
	const ownedWarpTargets = $derived(targets.filter((t) => t.isWarp && !t.protected));
	const ownedProtonTargets = $derived(targets.filter((t) => t.isProton && !t.protected));
	const protonTunnel = $derived(ownedProtonTargets[0] ?? null);
	const selectableProfileTargets = $derived(targets.filter(profileTargetSelectable));
	const history = $derived(moduleState?.history ?? []);
	const statsEntries = $derived(Object.values(moduleState?.stats ?? {}));
	const selectedSwapTarget = $derived(findTargetByKey(targets, warpSwapTargetKey));
	const scannerStatus = $derived(moduleState?.scanner ?? emptyScanStatus());
	const findJunkStatus = $derived(moduleState?.findJunk ?? emptyFindJunkStatus());
	const visibleScanHits = $derived(scannerStatus.hits.slice(0, SCAN_HITS_DISPLAY_LIMIT));
	const hiddenScanHits = $derived(Math.max(0, scannerStatus.hits.length - visibleScanHits.length));
	const visibleJunk = $derived(visibleJunkAttempts(findJunkStatus));
	const obfuscationOptions = $derived(
		obfuscationSources.map((s) => ({
			value: `${s.mode}:${s.id}`,
			label: `${s.name || s.id}${s.iface ? ` (${s.iface})` : ''}${s.running ? ' *' : ''}`,
		})),
	);

	async function load() {
		const seq = ++loadSeq;
		pending = true;
		loadError = null;
		try {
			const r = await getStatus();
			if (seq !== loadSeq) return;
			status = r;
			loaded = true;
		} catch (e) {
			if (seq !== loadSeq) return;
			loadError = apiErrorText(e);
		} finally {
			if (seq === loadSeq) pending = false;
		}
	}

	async function loadState() {
		const seq = ++stateSeq;
		statePending = true;
		stateError = null;
		try {
			const next = await getState();
			if (seq !== stateSeq) return;
			moduleState = next;
			if (next.account && warpAddressInput === '') {
				warpAddressInput = next.account.addressV4;
			}
			if (!awgDirty) {
				awgDraft = awgDraftFromParams(next.config.awg);
			}
			if (!warpRouteDirty) {
				const savedRoute = next.config.warpApiRoute;
				warpIfname = savedRoute?.ifname ?? '';
				warpDns = savedRoute?.dns.join(', ') ?? '';
			}
		} catch (e) {
			if (seq !== stateSeq) return;
			stateError = apiErrorText(e);
		} finally {
			if (seq === stateSeq) statePending = false;
		}
	}

	async function loadTargets() {
		const seq = ++targetsSeq;
		targetsPending = true;
		targetsError = null;
		try {
			const next = await getTargets();
			if (seq !== targetsSeq) return;
			targetsData = next;
		} catch (e) {
			if (seq !== targetsSeq) return;
			targetsError = apiErrorText(e);
		} finally {
			if (seq === targetsSeq) targetsPending = false;
		}
	}

	function refreshAll() {
		void load();
		void loadState();
		void loadTargets();
	}

	function warpOriginText(origin: WarpTokenOrigin): string {
		switch (origin) {
			case 'official':
				return m.m_freevpn_warp_origin_official();
			case 'relay':
				return m.m_freevpn_warp_origin_relay();
			case 'unknown':
				return m.m_freevpn_warp_origin_unknown();
		}
	}

	function timestampText(unixSeconds: number): string {
		if (!Number.isFinite(unixSeconds) || unixSeconds <= 0) return '—';
		const date = new Date(unixSeconds * 1000);
		if (Number.isNaN(date.getTime())) return '—';
		return date.toISOString().replace('T', ' ').slice(0, 16);
	}

	function modeText(mode: TargetMode): string {
		return mode === 'native' ? m.m_freevpn_tunnels_mode_native() : m.m_freevpn_tunnels_mode_kernel();
	}

	function awgSourceParams(key: string, protocol: ProtocolKind): AwgParams | undefined {
		if (protocol !== 'awg' || key.length === 0) return undefined;
		const found = obfuscationSources.find((s) => `${s.mode}:${s.id}` === key);
		return found ? { ...found.awg } : undefined;
	}

	function profileNameById(id: string): string {
		const profile = profiles.find((p) => p.id === id);
		if (profile && profile.name) return profile.name;
		return id || '—';
	}

	async function runWarpAction(fn: () => Promise<void>): Promise<boolean> {
		if (warpBusy) return false;
		warpBusy = true;
		warpError = null;
		try {
			await fn();
			await Promise.all([loadState(), loadTargets()]);
			return true;
		} catch (e) {
			warpError = apiErrorText(e);
			return false;
		} finally {
			warpBusy = false;
		}
	}

	async function handleWarpRegister(force: boolean): Promise<boolean> {
		const relayUrl = warpRelayUrl.trim();
		const route = buildProtonRouteOptions(warpIfname, warpDns);
		if (!route.ok) {
			warpError = formErrorText(route.code);
			return false;
		}
		const opts = route.value;
		return runWarpAction(async () => {
			if (opts !== undefined) {
				await registerWarpAccount({ force, relayUrl, ...opts });
			} else {
				await registerWarpAccount({ force, relayUrl });
			}
			warpRelayUrl = '';
		});
	}

	async function handleWarpImport(): Promise<boolean> {
		const raw = warpImportRaw;
		const route = buildProtonRouteOptions(warpIfname, warpDns);
		if (!route.ok) {
			warpError = formErrorText(route.code);
			return false;
		}
		const opts = route.value;
		return runWarpAction(async () => {
			if (opts !== undefined) {
				await importWarpAccount(raw, opts);
			} else {
				await importWarpAccount(raw);
			}
			warpImportRaw = '';
		});
	}

	async function handleWarpLicense(): Promise<boolean> {
		const license = warpLicenseKey;
		const route = buildProtonRouteOptions(warpIfname, warpDns);
		if (!route.ok) {
			warpError = formErrorText(route.code);
			return false;
		}
		const opts = route.value;
		return runWarpAction(async () => {
			if (opts !== undefined) {
				await setWarpLicense(license, opts);
			} else {
				await setWarpLicense(license);
			}
			warpLicenseKey = '';
		});
	}

	async function handleWarpAddress(): Promise<boolean> {
		const address = warpAddressInput;
		return runWarpAction(async () => {
			const updated = await setWarpAddress(address);
			warpAddressInput = updated.addressV4;
		});
	}

	async function handleWarpDelete(): Promise<boolean> {
		const route = buildProtonRouteOptions(warpIfname, warpDns);
		if (!route.ok) {
			warpError = formErrorText(route.code);
			return false;
		}
		const opts = route.value;
		return runWarpAction(async () => {
			if (opts !== undefined) {
				await deleteWarpAccount(opts);
			} else {
				await deleteWarpAccount();
			}
			warpAddressInput = '';
		});
	}

	async function handleWarpRouteSave(): Promise<boolean> {
		if (moduleState === null) return false;
		const route = buildProtonRouteOptions(warpIfname, warpDns);
		if (!route.ok) {
			warpError = formErrorText(route.code);
			return false;
		}
		const nextRoute =
			route.value?.ifname && route.value.dns && route.value.dns.length > 0
				? { ifname: route.value.ifname, dns: [...route.value.dns] }
				: null;
		const currentConfig = moduleState.config;
		return runWarpAction(async () => {
			const saved = await saveConfig(withWarpApiRoute(currentConfig, nextRoute));
			if (moduleState !== null) {
				moduleState = { ...moduleState, config: saved };
			}
			warpRouteDirty = false;
			warpIfname = saved.warpApiRoute?.ifname ?? '';
			warpDns = saved.warpApiRoute?.dns.join(', ') ?? '';
		});
	}

	async function confirmWarpAction() {
		const action = warpConfirm;
		if (action === null) return;
		const ok = action === 'reissue' ? await handleWarpRegister(true) : await handleWarpDelete();
		if (ok) warpConfirm = null;
	}

	async function createWarpTunnel() {
		if (warpTunnelBusy) return;
		warpApplyError = null;
		warpApplyNotice = null;
		warpApplyWarnings = [];
		const route = buildProtonRouteOptions(warpIfname, warpDns);
		if (!route.ok) {
			warpApplyError = formErrorText(route.code);
			return;
		}
		const built = buildWarpCreateRequest({
			endpoint: warpCreateEndpoint,
			colo: warpCreateColo,
			name: warpCreateName,
			addressV4: warpCreateAddress,
			mode: warpCreateMode,
			protocol: warpCreateProtocol,
			enableAutopilot: warpCreateAutopilot,
			reuseAccount: warpCreateReuse,
			awg: awgSourceParams(warpCreateObfKey, warpCreateProtocol),
			route: route.value,
		});
		if (!built.ok) {
			warpApplyError = formErrorText(built.code);
			return;
		}
		warpTunnelBusy = true;
		try {
			const res = await applyTunnel(built.value);
			warpApplyNotice = () =>
				m.m_freevpn_apply_success_create({ name: res.name || res.tunnelId });
			warpApplyWarnings = res.warnings.map(licenseWarningText);
			await Promise.all([loadState(), loadTargets()]);
		} catch (e) {
			warpApplyError = apiErrorText(e);
		} finally {
			warpTunnelBusy = false;
		}
	}

	function onWarpSwapTargetChange(e: Event): void {
		const value = (e.currentTarget as HTMLSelectElement).value;
		warpSwapTargetKey = value;
		const found = findTargetByKey(targets, value);
		if (found !== null) {
			warpSwapEndpoint = found.endpoint;
		}
	}

	async function swapWarpTunnel() {
		if (warpTunnelBusy) return;
		warpApplyError = null;
		warpApplyNotice = null;
		warpApplyWarnings = [];
		const target = findTargetByKey(targets, warpSwapTargetKey);
		const built = buildWarpSwapRequest({
			target,
			endpoint: warpSwapEndpoint,
			colo: warpSwapColo,
			protocol: warpSwapProtocol,
			enableAutopilot: false,
			awg: awgSourceParams(warpSwapObfKey, warpSwapProtocol),
		});
		if (!built.ok) {
			warpApplyError = formErrorText(built.code);
			return;
		}
		warpTunnelBusy = true;
		try {
			const res = await applyTunnel(built.value);
			warpApplyNotice = () =>
				m.m_freevpn_apply_success_swap({ name: res.name || res.tunnelId });
			warpApplyWarnings = res.warnings.map(licenseWarningText);
			await Promise.all([loadState(), loadTargets()]);
		} catch (e) {
			warpApplyError = apiErrorText(e);
		} finally {
			warpTunnelBusy = false;
		}
	}

	function downloadConf(filename: string, content: string): void {
		const safeName = filename.replace(/[\\/:*?"<>|]/g, '_') || 'warp.conf';
		const url = URL.createObjectURL(new Blob([content], { type: 'text/plain;charset=utf-8' }));
		const link = document.createElement('a');
		link.href = url;
		link.download = safeName;
		document.body.appendChild(link);
		link.click();
		link.remove();
		URL.revokeObjectURL(url);
	}

	async function handleWarpExport() {
		if (warpExportBusy) return;
		warpExportError = null;
		warpExportNotice = null;
		const target = findTargetByKey(targets, warpExportTargetKey);
		if (warpExportTargetKey !== '' && target === null) {
			warpExportError = formErrorText('target_required');
			return;
		}
		const built = buildExportRequest({
			endpoint: warpExportEndpoint,
			colo: warpExportColo,
			protocol: warpExportProtocol,
			target,
		});
		if (!built.ok) {
			warpExportError = formErrorText(built.code);
			return;
		}
		warpExportBusy = true;
		try {
			const res = await exportWarpConf(built.value);
			downloadConf(res.filename, res.content);
			warpExportNotice = () => m.m_freevpn_warp_export_done({ name: res.filename });
		} catch (e) {
			warpExportError = apiErrorText(e);
		} finally {
			warpExportBusy = false;
		}
	}

	async function runProtonAccAction(fn: () => Promise<void>): Promise<boolean> {
		if (protonAccBusy) return false;
		protonAccBusy = true;
		protonAccError = null;
		try {
			await fn();
			await Promise.all([loadState(), loadTargets()]);
			return true;
		} catch (e) {
			protonAccError = apiErrorText(e);
			return false;
		} finally {
			protonAccBusy = false;
		}
	}

	async function handleProtonConnect(): Promise<boolean> {
		const route = buildProtonRouteOptions(protonAccIfname, protonAccDns);
		if (!route.ok) {
			protonAccError = formErrorText(route.code);
			return false;
		}
		const opts = route.value;
		return runProtonAccAction(async () => {
			if (opts !== undefined) {
				await connectProton(opts);
			} else {
				await connectProton();
			}
		});
	}

	async function handleProtonImport(): Promise<boolean> {
		const raw = protonAccImportRaw;
		return runProtonAccAction(async () => {
			await importProton(raw);
			protonAccImportRaw = '';
		});
	}

	async function handleProtonRefresh(): Promise<boolean> {
		const route = buildProtonRouteOptions(protonAccIfname, protonAccDns);
		if (!route.ok) {
			protonAccError = formErrorText(route.code);
			return false;
		}
		const opts = route.value;
		return runProtonAccAction(async () => {
			if (opts !== undefined) {
				await refreshProton(opts);
			} else {
				await refreshProton();
			}
		});
	}

	async function handleProtonDelete(): Promise<boolean> {
		return runProtonAccAction(async () => {
			await deleteProton();
		});
	}

	async function confirmProtonDelete() {
		const ok = await handleProtonDelete();
		if (ok) protonAccConfirmDelete = false;
	}

	async function applyProtonServer(server: ProtonServer) {
		if (protonTunnelBusy) return;
		protonTunnelError = null;
		protonTunnelNotice = null;
		protonTunnelWarnings = [];
		const built =
			protonTunnel !== null
				? buildProtonSwapRequest({ target: protonTunnel, serverEndpoint: server.endpoint })
				: buildProtonCreateRequest({
						serverEndpoint: server.endpoint,
						mode: protonCreateMode,
						name: '',
						enableAutopilot: protonCreateAutopilot,
					});
		if (!built.ok) {
			protonTunnelError = formErrorText(built.code);
			return;
		}
		protonTunnelBusy = true;
		try {
			const res = await applyTunnel(built.value);
			protonTunnelNotice =
				built.value.action === 'create'
					? () => m.m_freevpn_apply_success_create({ name: res.name || res.tunnelId })
					: () => m.m_freevpn_apply_success_swap({ name: res.name || res.tunnelId });
			protonTunnelWarnings = res.warnings.map(licenseWarningText);
			await Promise.all([loadState(), loadTargets()]);
		} catch (e) {
			protonTunnelError = apiErrorText(e);
		} finally {
			protonTunnelBusy = false;
		}
	}

	function touchAwg() {
		awgDirty = true;
		configNotice = null;
	}

	async function saveAwgConfig() {
		if (configSaving || moduleState === null) return;
		configError = null;
		configNotice = null;
		const built = buildAwgParams(awgDraft, moduleState.config.awg);
		if (!built.ok) {
			configError = formErrorText(built.code);
			return;
		}
		configSaving = true;
		try {
			const saved = await saveConfig(withAwg(moduleState.config, built.value));
			moduleState = { ...moduleState, config: saved };
			awgDraft = awgDraftFromParams(saved.awg);
			awgDirty = false;
			configNotice = () => m.m_freevpn_config_saved();
		} catch (e) {
			configError = apiErrorText(e);
		} finally {
			configSaving = false;
		}
	}

	async function saveProfileConfig(
		mutate: (current: FreevpnState['config']) => FreevpnState['config'],
	): Promise<boolean> {
		if (profileBusy || moduleState === null) return false;
		profileBusy = true;
		profilesError = null;
		profilesNotice = null;
		try {
			const saved = await saveConfig(mutate(moduleState.config));
			moduleState = { ...moduleState, config: saved };
			profilesNotice = () => m.m_freevpn_profiles_saved();
			return true;
		} catch (e) {
			profilesError = apiErrorText(e);
			return false;
		} finally {
			profileBusy = false;
		}
	}

	function changeProfileMode(mode: ProfileMode, onFailure?: () => void) {
		void saveProfileConfig((current) => withProfileMode(current, mode)).then((ok) => {
			if (!ok) onFailure?.();
		});
	}

	function onProfileModeChange(e: Event): void {
		const input = e.currentTarget as HTMLInputElement;
		const value = input.value;
		changeProfileMode(value === 'multi' ? 'multi' : 'single', () => {
			const previous = moduleState?.config.profileMode === 'multi' ? 'multi' : 'single';
			for (const el of document.querySelectorAll<HTMLInputElement>(
				'input[name="freevpn-profile-mode"]',
			)) {
				el.checked = el.value === previous;
			}
		});
	}

	function changeAutoRename(checked: boolean, box: HTMLInputElement) {
		void (async () => {
			const ok = await saveProfileConfig((current) => withAutoRename(current, checked));
			if (!ok && moduleState !== null) {
				box.checked = moduleState.config.autoRename !== false;
			}
		})();
	}

	function onAutoRenameChange(e: Event): void {
		const box = e.currentTarget as HTMLInputElement;
		changeAutoRename(box.checked, box);
	}

	function toggleProfile(profileId: string, enabled: boolean, box: HTMLInputElement) {
		void saveProfileConfig((current) => withProfileEnabled(current, profileId, !enabled)).then(
			(ok) => {
				if (!ok) box.checked = enabled;
			},
		);
	}

	function onProfileToggle(e: Event, profileId: string, enabled: boolean): void {
		const box = e.currentTarget as HTMLInputElement;
		toggleProfile(profileId, enabled, box);
	}

	function openNewProfile() {
		profileFormError = null;
		editingProfileIndex = null;
		profileDraft = emptyProfileDraft(selectableProfileTargets);
		profileFormOpen = true;
	}

	function openEditProfile(profileId: string) {
		const index = profiles.findIndex((p) => p.id === profileId);
		if (index < 0) return;
		profileFormError = null;
		editingProfileIndex = index;
		profileDraft = profileDraftFromProfile(profiles[index], targets);
		profileFormOpen = true;
	}

	function closeProfileForm() {
		profileFormOpen = false;
		profileFormError = null;
		editingProfileIndex = null;
	}

	async function saveProfile() {
		profileFormError = null;
		const built = buildAutopilotProfile(profileDraft, targets);
		if (!built.ok) {
			profileFormError = formErrorText(built.code);
			return;
		}
		const ok = await saveProfileConfig((current) =>
			withProfileUpsert(current, editingProfileIndex, built.value),
		);
		if (ok) closeProfileForm();
	}

	function askDeleteProfile(profileId: string) {
		profileConfirmDeleteId = profileId;
	}

	async function confirmDeleteProfile() {
		const id = profileConfirmDeleteId;
		if (id === null) return;
		const ok = await saveProfileConfig((current) => withProfileRemoved(current, id));
		if (ok) {
			profileConfirmDeleteId = null;
			if (profileFormOpen && editingProfileIndex !== null) {
				closeProfileForm();
			}
		}
	}

	async function handleClearHistory() {
		if (historyBusy) return;
		historyBusy = true;
		historyError = null;
		historyNotice = null;
		try {
			await clearHistory();
			await loadState();
			historyNotice = () => m.m_freevpn_history_cleared();
			historyConfirm = false;
		} catch (e) {
			historyError = apiErrorText(e);
		} finally {
			historyBusy = false;
		}
	}

	async function handleResetStats() {
		if (statsBusy) return;
		statsBusy = true;
		statsError = null;
		statsNotice = null;
		try {
			await resetStats();
			await loadState();
			statsNotice = () => m.m_freevpn_stats_reset_done();
			statsConfirm = false;
		} catch (e) {
			statsError = apiErrorText(e);
		} finally {
			statsBusy = false;
		}
	}

	async function handleStartScan() {
		if (scanBusy || !moduleState) return;
		scanError = null;
		scanNotice = null;
		const built = buildScanRequest(scanForm);
		if (!built.ok) {
			scanError = scannerFormErrorText(built.code);
			return;
		}
		scanBusy = true;
		try {
			const status = await startScan(built.value);
			if (moduleState !== null) {
				moduleState = { ...moduleState, scanner: status };
			}
			scanNotice = () => m.m_freevpn_scanner_started();
		} catch (e) {
			scanError = apiErrorText(e);
		} finally {
			scanBusy = false;
		}
	}

	async function handleStopScan() {
		if (scanBusy) return;
		scanError = null;
		scanNotice = null;
		scanBusy = true;
		try {
			await stopScan();
			await loadState();
			scanNotice = () => m.m_freevpn_scanner_stop_done();
		} catch (e) {
			scanError = apiErrorText(e);
		} finally {
			scanBusy = false;
		}
	}

	async function handleStartFindJunk() {
		if (junkBusy || !moduleState) return;
		junkError = null;
		junkNotice = null;
		const built = buildFindJunkRequest(junkForm);
		if (!built.ok) {
			junkError = scannerFormErrorText(built.code);
			return;
		}
		junkBusy = true;
		try {
			const status = await startFindJunk(built.value);
			if (moduleState !== null) {
				moduleState = { ...moduleState, findJunk: status };
			}
			junkNotice = () => m.m_freevpn_junk_started();
		} catch (e) {
			junkError = apiErrorText(e);
		} finally {
			junkBusy = false;
		}
	}

	async function handleStopFindJunk() {
		if (junkBusy) return;
		junkError = null;
		junkNotice = null;
		junkBusy = true;
		try {
			await stopFindJunk();
			await loadState();
			junkNotice = () => m.m_freevpn_junk_stop_done();
		} catch (e) {
			junkError = apiErrorText(e);
		} finally {
			junkBusy = false;
		}
	}

	async function handleApplyJunkAttempt(attempt: number) {
		if (junkApplyBusy || moduleState === null) return;
		junkError = null;
		junkNotice = null;
		const status = findJunkStatus;
		if (status.runId <= 0 || status.running) return;
		junkApplyBusy = true;
		try {
			await applyFindJunk({ runId: status.runId, attempt });
			await loadState();
			junkNotice = () => m.m_freevpn_junk_applied_notice();
		} catch (e) {
			junkError = apiErrorText(e);
		} finally {
			junkApplyBusy = false;
		}
	}

	onMount(() => {
		refreshAll();
		const unsubs: (() => void)[] = [];
		for (const key of FREEVPN_RESOURCES) {
			if (key === FREEVPN_STATUS_RESOURCE) continue;
			unsubs.push(
				onResourceInvalidated(key, () => {
					void loadState();
				}),
			);
		}
		unsubs.push(
			onResourceInvalidated(FREEVPN_STATUS_RESOURCE, () => {
				refreshAll();
			}),
		);
		return () => {
			for (const unsub of unsubs) unsub();
		};
	});
</script>

<svelte:head>
	<title>{m.m_freevpn_title()}</title>
</svelte:head>

<PageContainer width="narrow">
	<PageHeader title={m.m_freevpn_title()} />
	<Card>
		<div class="flex flex-col gap-3">
			{#if !loaded && !loadError}
				<p role="status">{m.m_freevpn_loading()}</p>
			{/if}
			{#if loadError}
				<p class="text-error" role="alert">{uiText(loadError)}</p>
			{/if}
			{#if status}
				<dl>
					<dt>{m.m_freevpn_status_module()}</dt>
					<dd>{status.module}</dd>
					<dt>{m.m_freevpn_status_ready()}</dt>
					<dd>{status.ready ? m.m_freevpn_ready_yes() : m.m_freevpn_ready_no()}</dd>
				</dl>
			{/if}
			<form
				onsubmit={(e) => {
					e.preventDefault();
					refreshAll();
				}}
			>
				<Button type="submit" loading={pending} disabled={pending}>
					{m.m_freevpn_refresh()}
				</Button>
			</form>
		</div>
	</Card>

	{#if stateError}
		<Card>
			<p class="text-error" role="alert">{uiText(stateError)}</p>
		</Card>
	{/if}
	{#if statePending && moduleState === null}
		<Card>
			<p role="status">{m.m_freevpn_state_loading()}</p>
		</Card>
	{/if}

	{#if moduleState}
		<Card>
			<section class="flex flex-col gap-3" data-provider="warp" aria-label={m.m_freevpn_warp_title()}>
				<h2 class="text-lg font-semibold">{m.m_freevpn_warp_title()}</h2>
				<dl class="grid grid-cols-2 gap-1 text-sm">
					<dt>{m.m_freevpn_warp_fetch_label()}</dt>
					<dd>
						{moduleState.fetchAvailable
							? m.m_freevpn_warp_fetch_yes()
							: m.m_freevpn_warp_fetch_no()}
					</dd>
					<dt>{m.m_freevpn_warp_scanner_label()}</dt>
					<dd>
						{moduleState.scannerAvailable
							? m.m_freevpn_warp_scanner_yes()
							: m.m_freevpn_warp_scanner_no()}
					</dd>
					<dt>{m.m_freevpn_warp_owned_label()}</dt>
					<dd>{moduleState.ownedCount}</dd>
					<dt>{m.m_freevpn_warp_pending_label()}</dt>
					<dd>{moduleState.pendingOpsCount}</dd>
				</dl>

				{#if account}
					{@const acct = account}
					<dl class="grid grid-cols-2 gap-1 rounded border p-2 text-sm">
						<dt>{m.m_freevpn_warp_type_label()}</dt>
						<dd>{acct.accountType}</dd>
						<dt>{m.m_freevpn_warp_plus_label()}</dt>
						<dd>
							{acct.licenseUnverified
								? m.m_freevpn_warp_plus_unverified()
								: acct.warpPlus
									? m.m_freevpn_warp_plus_active()
									: m.m_freevpn_warp_plus_free()}
						</dd>
						<dt>{m.m_freevpn_warp_address_label()}</dt>
						<dd>{acct.addressV4}</dd>
						<dt>{m.m_freevpn_warp_origin_label()}</dt>
						<dd>{warpOriginText(acct.tokenOrigin)}</dd>
						{#if acct.imported}
							<dt>{m.m_freevpn_warp_imported_label()}</dt>
							<dd>{m.m_freevpn_warp_imported_yes()}</dd>
						{/if}
						{#if acct.createdAtUnix > 0}
							<dt>{m.m_freevpn_warp_created_label()}</dt>
							<dd>{timestampText(acct.createdAtUnix)}</dd>
						{/if}
					</dl>
					{#if acct.hasToken && acct.tokenOrigin === 'unknown'}
						<p class="text-error text-sm" role="status">{m.m_freevpn_warp_origin_unknown_warn()}</p>
					{/if}
				{:else}
					<p class="text-sm">{m.m_freevpn_warp_no_account()}</p>
				{/if}

				{#if warpError}
					<p class="text-error text-sm" role="alert">{uiText(warpError)}</p>
				{/if}

				<div class="flex flex-col gap-2 border-t pt-2">
					<label class="flex flex-col gap-1 text-sm">
						{m.m_freevpn_warp_relay_label()}
						<input
							type="text"
							class="rounded border px-2 py-1 font-mono"
							autocomplete="off"
							data-field="warp-relay"
							bind:value={warpRelayUrl}
						/>
					</label>
					<div class="grid gap-2 md:grid-cols-2">
						<label class="flex flex-col gap-1 text-sm">
							{m.m_freevpn_warp_ifname_label()}
							<input
								type="text"
								class="rounded border px-2 py-1 font-mono"
								autocomplete="off"
								maxlength="15"
								data-field="warp-ifname"
								bind:value={warpIfname}
								oninput={() => {
									warpRouteDirty = true;
								}}
							/>
						</label>
						<label class="flex flex-col gap-1 text-sm">
							{m.m_freevpn_warp_dns_label()}
							<input
								type="text"
								class="rounded border px-2 py-1 font-mono"
								autocomplete="off"
								data-field="warp-dns"
								bind:value={warpDns}
								oninput={() => {
									warpRouteDirty = true;
								}}
							/>
						</label>
					</div>
					<div class="flex flex-wrap items-center gap-2">
						<p class="text-xs opacity-75">{m.m_freevpn_warp_route_hint()}</p>
						<button
							type="button"
							class="rounded border px-3 py-1 text-xs disabled:opacity-50"
							data-action="save-warp-route"
							disabled={warpBusy}
							onclick={() => void handleWarpRouteSave()}
						>
							{m.m_freevpn_config_save()}
						</button>
					</div>
					<div class="flex flex-wrap gap-2">
						<button
							type="button"
							class="rounded border px-3 py-1 text-sm disabled:opacity-50"
							disabled={warpBusy}
							onclick={() => void handleWarpRegister(false)}
						>
							{m.m_freevpn_warp_action_register()}
						</button>
						{#if account}
							<button
								type="button"
								class="rounded border px-3 py-1 text-sm disabled:opacity-50"
								disabled={warpBusy}
								onclick={() => {
									warpConfirm = 'reissue';
								}}
							>
								{m.m_freevpn_warp_action_reissue()}
							</button>
							<button
								type="button"
								class="rounded border px-3 py-1 text-sm disabled:opacity-50"
								disabled={warpBusy}
								onclick={() => {
									warpConfirm = 'delete';
								}}
							>
								{m.m_freevpn_warp_action_delete()}
							</button>
						{/if}
					</div>
					{#if warpConfirm !== null}
						<div
							class="flex flex-col gap-2 rounded border p-2"
							role="alertdialog"
							aria-label={warpConfirm === 'delete'
								? m.m_freevpn_warp_confirm_delete_title()
								: m.m_freevpn_warp_confirm_reissue_title()}
						>
							<p class="font-medium">
								{warpConfirm === 'delete'
									? m.m_freevpn_warp_confirm_delete_title()
									: m.m_freevpn_warp_confirm_reissue_title()}
							</p>
							<p class="text-sm">
								{warpConfirm === 'delete'
									? m.m_freevpn_warp_confirm_delete_text()
									: m.m_freevpn_warp_confirm_reissue_text()}
							</p>
							<div class="flex flex-wrap gap-2">
								<button
									type="button"
									class="rounded border px-3 py-1 text-sm disabled:opacity-50"
									disabled={warpBusy}
									onclick={() => void confirmWarpAction()}
								>
									{warpConfirm === 'delete'
										? m.m_freevpn_action_delete()
										: m.m_freevpn_warp_confirm_reissue_action()}
								</button>
								<button
									type="button"
									class="rounded border px-3 py-1 text-sm disabled:opacity-50"
									disabled={warpBusy}
									onclick={() => {
										warpConfirm = null;
									}}
								>
									{m.m_freevpn_action_cancel()}
								</button>
							</div>
						</div>
					{/if}
				</div>

				{#if account}
					<div class="flex flex-col gap-2 border-t pt-2">
						<label class="flex flex-col gap-1 text-sm">
							{m.m_freevpn_warp_license_label()}
							<input
								type="password"
								class="rounded border px-2 py-1 font-mono"
								autocomplete="off"
								data-field="warp-license"
								bind:value={warpLicenseKey}
							/>
						</label>
						<button
							type="button"
							class="w-fit rounded border px-3 py-1 text-sm disabled:opacity-50"
							disabled={warpBusy || !account.hasToken || account.tokenOrigin === 'unknown'}
							onclick={() => void handleWarpLicense()}
						>
							{m.m_freevpn_warp_action_license()}
						</button>

						<label class="flex flex-col gap-1 text-sm">
							{m.m_freevpn_warp_address_label()}
							<input
								type="text"
								class="rounded border px-2 py-1 font-mono"
								autocomplete="off"
								data-field="warp-address"
								bind:value={warpAddressInput}
							/>
						</label>
						<button
							type="button"
							class="w-fit rounded border px-3 py-1 text-sm disabled:opacity-50"
							disabled={warpBusy}
							onclick={() => void handleWarpAddress()}
						>
							{m.m_freevpn_warp_action_address()}
						</button>
					</div>
				{/if}

				<div class="flex flex-col gap-2 border-t pt-2">
					<label class="flex flex-col gap-1 text-sm">
						{m.m_freevpn_warp_import_label()}
						<textarea
							class="rounded border px-2 py-1 font-mono"
							rows="3"
							autocomplete="off"
							spellcheck="false"
							data-field="warp-import"
							bind:value={warpImportRaw}
						></textarea>
					</label>
					<button
						type="button"
						class="w-fit rounded border px-3 py-1 text-sm disabled:opacity-50"
						disabled={warpBusy || warpImportRaw.trim().length === 0}
						onclick={() => void handleWarpImport()}
					>
						{m.m_freevpn_warp_action_import()}
					</button>
				</div>
			</section>
		</Card>

		<Card>
			<section class="flex flex-col gap-3" data-provider="warp-tunnels" aria-label={m.m_freevpn_tunnel_targets_title()}>
				<h2 class="text-lg font-semibold">{m.m_freevpn_tunnel_targets_title()}</h2>
				{#if targetsPending}
					<p role="status">{m.m_freevpn_tunnels_loading()}</p>
				{/if}
				{#if targetsError}
					<p class="text-error" role="alert">{uiText(targetsError)}</p>
				{/if}
				{#if targetsData !== null && targets.length === 0 && !targetsPending}
					<p class="text-sm">{m.m_freevpn_tunnels_empty()}</p>
				{:else if targets.length > 0}
					<div class="freevpn-table-wrap">
					<table class="w-full text-sm">
						<thead>
							<tr class="text-left">
								<th>{m.m_freevpn_tunnels_col_mode()}</th>
								<th>{m.m_freevpn_tunnels_col_name()}</th>
								<th>{m.m_freevpn_tunnels_col_endpoint()}</th>
								<th>{m.m_freevpn_tunnels_col_address()}</th>
								<th>{m.m_freevpn_tunnels_col_provider()}</th>
								<th>{m.m_freevpn_tunnels_col_state()}</th>
							</tr>
						</thead>
						<tbody>
							{#each targets as t (`${t.mode}:${t.id}`)}
								<tr data-tunnel={`${t.mode}:${t.id}`}>
									<td>{modeText(t.mode)}</td>
									<td>
										{t.name || t.id}
										{#if t.iface}<span class="text-xs opacity-70"> · {t.iface}</span>{/if}
									</td>
									<td class="font-mono">{t.endpoint || '—'}</td>
									<td class="font-mono">{t.addressV4 || '—'}</td>
									<td>
										{t.isProton
											? m.m_freevpn_tunnels_provider_proton()
											: t.isWarp
												? m.m_freevpn_tunnels_provider_warp()
												: '—'}
									</td>
									<td>
										{t.running ? m.m_freevpn_tunnels_running() : m.m_freevpn_tunnels_stopped()}
										{#if t.protected}
											· {m.m_freevpn_tunnels_badge_protected()}
										{/if}
									</td>
								</tr>
							{/each}
						</tbody>
					</table>
					</div>
				{/if}

				<div class="grid gap-4 border-t pt-2 md:grid-cols-2">
					<div class="flex flex-col gap-2">
						<h3 class="font-semibold">{m.m_freevpn_warp_create_title()}</h3>
						{#if account === null}
							<p class="text-xs opacity-80">{m.m_freevpn_no_warp_account_hint()}</p>
						{/if}
						<label class="flex flex-col gap-1 text-sm">
							{m.m_freevpn_field_endpoint()}
							<input
								type="text"
								class="rounded border px-2 py-1 font-mono"
								autocomplete="off"
								placeholder="203.0.113.10:2408"
								data-field="warp-create-endpoint"
								bind:value={warpCreateEndpoint}
							/>
						</label>
						<label class="flex flex-col gap-1 text-sm">
							{m.m_freevpn_field_name()}
							<input
								type="text"
								class="rounded border px-2 py-1"
								autocomplete="off"
								data-field="warp-create-name"
								bind:value={warpCreateName}
							/>
						</label>
						<div class="grid grid-cols-2 gap-2">
							<label class="flex flex-col gap-1 text-sm">
								{m.m_freevpn_field_mode()}
								<select class="rounded border px-2 py-1" data-field="warp-create-mode"
								bind:value={warpCreateMode}>
									<option value="kernel">{m.m_freevpn_tunnels_mode_kernel()}</option>
									<option value="native">{m.m_freevpn_tunnels_mode_native()}</option>
								</select>
							</label>
							<label class="flex flex-col gap-1 text-sm">
								{m.m_freevpn_field_protocol()}
								<select class="rounded border px-2 py-1" data-field="warp-create-protocol"
								bind:value={warpCreateProtocol}>
									<option value="awg">AmneziaWG</option>
									<option value="wg">WireGuard</option>
								</select>
							</label>
						</div>
						<div class="grid grid-cols-2 gap-2">
							<label class="flex flex-col gap-1 text-sm">
								{m.m_freevpn_field_address_v4()}
								<input
									type="text"
									class="rounded border px-2 py-1 font-mono"
									autocomplete="off"
									data-field="warp-create-address"
									bind:value={warpCreateAddress}
								/>
							</label>
							<label class="flex flex-col gap-1 text-sm">
								{m.m_freevpn_field_colo()}
								<input
									type="text"
									class="rounded border px-2 py-1 font-mono"
									autocomplete="off"
									data-field="warp-create-colo"
									bind:value={warpCreateColo}
								/>
							</label>
						</div>
						{#if warpCreateProtocol === 'awg' && obfuscationOptions.length > 0}
							<label class="flex flex-col gap-1 text-sm">
								{m.m_freevpn_field_obfuscation()}
								<select class="rounded border px-2 py-1" data-field="warp-create-obf"
									bind:value={warpCreateObfKey}>
									<option value="">{m.m_freevpn_obfuscation_default()}</option>
									{#each obfuscationOptions as o (o.value)}
										<option value={o.value}>{o.label}</option>
									{/each}
								</select>
							</label>
						{/if}
						<label class="flex items-center gap-2 text-sm">
							<input type="checkbox" data-field="warp-create-autopilot"
							bind:checked={warpCreateAutopilot} />
							<span>{m.m_freevpn_field_enable_autopilot()}</span>
						</label>
						<label class="flex items-center gap-2 text-sm">
							<input type="checkbox" data-field="warp-create-reuse"
							bind:checked={warpCreateReuse} />
							<span>{m.m_freevpn_field_reuse_account()}</span>
						</label>
						<button
							type="button"
							class="w-fit rounded border px-3 py-1 text-sm disabled:opacity-50"
							disabled={warpTunnelBusy || account === null}
							onclick={() => void createWarpTunnel()}
						>
							{m.m_freevpn_action_create_tunnel()}
						</button>
					</div>

					<div class="flex flex-col gap-2">
						<h3 class="font-semibold">{m.m_freevpn_warp_swap_title()}</h3>
						{#if ownedWarpTargets.length === 0}
							<p class="text-xs opacity-80">{m.m_freevpn_no_swap_target()}</p>
						{/if}
						<label class="flex flex-col gap-1 text-sm">
							{m.m_freevpn_field_target()}
							<select
								class="rounded border px-2 py-1"
								data-field="warp-swap-target"
								value={warpSwapTargetKey}
								onchange={onWarpSwapTargetChange}
							>
								<option value="">—</option>
								{#each ownedWarpTargets as t (`${t.mode}:${t.id}`)}
									<option value={targetKey(t)}>{t.name || t.id} ({modeText(t.mode)})</option>
								{/each}
							</select>
						</label>
						<label class="flex flex-col gap-1 text-sm">
							{m.m_freevpn_field_endpoint()}
							<input
								type="text"
								class="rounded border px-2 py-1 font-mono"
								autocomplete="off"
								data-field="warp-swap-endpoint"
								bind:value={warpSwapEndpoint}
							/>
						</label>
						<div class="grid grid-cols-2 gap-2">
							<label class="flex flex-col gap-1 text-sm">
								{m.m_freevpn_field_colo()}
								<input
									type="text"
									class="rounded border px-2 py-1 font-mono"
									autocomplete="off"
									data-field="warp-swap-colo"
									bind:value={warpSwapColo}
								/>
							</label>
							<label class="flex flex-col gap-1 text-sm">
								{m.m_freevpn_field_protocol()}
								<select class="rounded border px-2 py-1" data-field="warp-swap-protocol"
									bind:value={warpSwapProtocol}>
									<option value="awg">AmneziaWG</option>
									<option value="wg">WireGuard</option>
								</select>
							</label>
						</div>
						{#if warpSwapProtocol === 'awg' && obfuscationOptions.length > 0}
							<label class="flex flex-col gap-1 text-sm">
								{m.m_freevpn_field_obfuscation()}
								<select class="rounded border px-2 py-1" data-field="warp-swap-obf"
									bind:value={warpSwapObfKey}>
									<option value="">{m.m_freevpn_obfuscation_default()}</option>
									{#each obfuscationOptions as o (o.value)}
										<option value={o.value}>{o.label}</option>
									{/each}
								</select>
							</label>
						{/if}
						<button
							type="button"
							class="w-fit rounded border px-3 py-1 text-sm disabled:opacity-50"
							disabled={warpTunnelBusy || selectedSwapTarget === null}
							onclick={() => void swapWarpTunnel()}
						>
							{m.m_freevpn_action_swap_tunnel()}
						</button>
					</div>
				</div>

				{#if warpApplyError}
					<p class="text-error text-sm" role="alert">{uiText(warpApplyError)}</p>
				{/if}
				{#if warpApplyNotice}
					<p class="text-sm" role="status">{uiText(warpApplyNotice)}</p>
				{/if}
				{#if warpApplyWarnings.length > 0}
					<ul class="text-sm">
						{#each warpApplyWarnings as w, i (i)}
							<li>{m.m_freevpn_apply_warning_license({ reason: uiText(w) })}</li>
						{/each}
					</ul>
				{/if}

				<div class="flex flex-col gap-2 border-t pt-2">
					<h3 class="font-semibold">{m.m_freevpn_warp_export_title()}</h3>
					<p class="text-xs opacity-80">{m.m_freevpn_warp_export_hint()}</p>
					<div class="grid gap-2 md:grid-cols-3">
						<label class="flex flex-col gap-1 text-sm">
							{m.m_freevpn_field_target()}
							<select class="rounded border px-2 py-1" data-field="warp-export-target"
								bind:value={warpExportTargetKey}>
								<option value="">{m.m_freevpn_warp_export_scope_main()}</option>
								{#each ownedWarpTargets as t (`${t.mode}:${t.id}`)}
									<option value={targetKey(t)}>{t.name || t.id} ({modeText(t.mode)})</option>
								{/each}
							</select>
						</label>
						<label class="flex flex-col gap-1 text-sm">
							{m.m_freevpn_field_endpoint()}
							<input
								type="text"
								class="rounded border px-2 py-1 font-mono"
								autocomplete="off"
								data-field="warp-export-endpoint"
								bind:value={warpExportEndpoint}
							/>
						</label>
						<label class="flex flex-col gap-1 text-sm">
							{m.m_freevpn_field_colo()}
							<input
								type="text"
								class="rounded border px-2 py-1 font-mono"
								autocomplete="off"
								data-field="warp-export-colo"
								bind:value={warpExportColo}
							/>
						</label>
					</div>
					<div class="flex flex-wrap items-end gap-2">
						<label class="flex flex-col gap-1 text-sm">
							{m.m_freevpn_field_protocol()}
							<select class="rounded border px-2 py-1" data-field="warp-export-protocol"
								bind:value={warpExportProtocol}>
								<option value="awg">AmneziaWG</option>
								<option value="wg">WireGuard</option>
							</select>
						</label>
						<button
							type="button"
							class="rounded border px-3 py-1 text-sm disabled:opacity-50"
							disabled={warpExportBusy}
							onclick={() => void handleWarpExport()}
						>
							{m.m_freevpn_warp_action_export()}
						</button>
					</div>
					{#if warpExportError}
						<p class="text-error text-sm" role="alert">{uiText(warpExportError)}</p>
					{/if}
					{#if warpExportNotice}
						<p class="text-sm" role="status">{uiText(warpExportNotice)}</p>
					{/if}
				</div>
			</section>
		</Card>

		<Card>
			<section class="flex flex-col gap-3" data-provider="proton-account" aria-label={m.m_freevpn_proton_acc_title()}>
				<h2 class="text-lg font-semibold">{m.m_freevpn_proton_acc_title()}</h2>
				{#if protonAccount}
					{@const protonAcc = protonAccount}
					<dl class="grid grid-cols-2 gap-1 rounded border p-2 text-sm">
						<dt>{m.m_freevpn_proton_acc_source_label()}</dt>
						<dd>
							{protonAcc.source === 'free'
								? m.m_freevpn_proton_acc_source_free()
								: m.m_freevpn_proton_acc_source_custom()}
						</dd>
						<dt>{m.m_freevpn_proton_acc_servers_label()}</dt>
						<dd>{protonAcc.serverCount}</dd>
					</dl>
				{:else}
					<p class="text-sm">{m.m_freevpn_proton_acc_none()}</p>
				{/if}

				{#if protonAccError}
					<p class="text-error text-sm" role="alert">{uiText(protonAccError)}</p>
				{/if}

				<div class="flex flex-col gap-2 border-t pt-2">
					<p class="text-sm">{m.m_freevpn_proton_acc_official_note()}</p>
					<div class="grid gap-2 md:grid-cols-2">
						<label class="flex flex-col gap-1 text-sm">
							{m.m_freevpn_proton_acc_ifname_label()}
							<input
								type="text"
								class="rounded border px-2 py-1 font-mono"
								autocomplete="off"
								maxlength="15"
								data-field="proton-ifname"
								bind:value={protonAccIfname}
							/>
						</label>
						<label class="flex flex-col gap-1 text-sm">
							{m.m_freevpn_proton_acc_dns_label()}
							<input
								type="text"
								class="rounded border px-2 py-1 font-mono"
								autocomplete="off"
								data-field="proton-dns"
								bind:value={protonAccDns}
							/>
						</label>
					</div>
					<p class="text-xs opacity-75">{m.m_freevpn_proton_acc_route_hint()}</p>
					<div class="flex flex-wrap gap-2">
						<button
							type="button"
							class="rounded border px-3 py-1 text-sm disabled:opacity-50"
							disabled={protonAccBusy}
							onclick={() => void handleProtonConnect()}
						>
							{m.m_freevpn_proton_acc_action_connect()}
						</button>
						{#if protonAccount?.source === 'free'}
							<button
								type="button"
								class="rounded border px-3 py-1 text-sm disabled:opacity-50"
								disabled={protonAccBusy}
								onclick={() => void handleProtonRefresh()}
							>
								{m.m_freevpn_proton_acc_action_refresh()}
							</button>
						{/if}
						{#if protonAccount}
							<button
								type="button"
								class="rounded border px-3 py-1 text-sm disabled:opacity-50"
								disabled={protonAccBusy}
								onclick={() => {
									protonAccConfirmDelete = true;
								}}
							>
								{m.m_freevpn_proton_acc_action_delete()}
							</button>
						{/if}
					</div>
					{#if protonAccConfirmDelete}
						<div
							class="flex flex-col gap-2 rounded border p-2"
							role="alertdialog"
							aria-label={m.m_freevpn_proton_confirm_delete_title()}
						>
							<p class="font-medium">{m.m_freevpn_proton_confirm_delete_title()}</p>
							<p class="text-sm">{m.m_freevpn_proton_confirm_delete_text()}</p>
							<div class="flex flex-wrap gap-2">
								<button
									type="button"
									class="rounded border px-3 py-1 text-sm disabled:opacity-50"
									disabled={protonAccBusy}
									onclick={() => void confirmProtonDelete()}
								>
									{m.m_freevpn_action_delete()}
								</button>
								<button
									type="button"
									class="rounded border px-3 py-1 text-sm disabled:opacity-50"
									disabled={protonAccBusy}
									onclick={() => {
										protonAccConfirmDelete = false;
									}}
								>
									{m.m_freevpn_action_cancel()}
								</button>
							</div>
						</div>
					{/if}
				</div>

				<div class="flex flex-col gap-2 border-t pt-2">
					<label class="flex flex-col gap-1 text-sm">
						{m.m_freevpn_proton_acc_import_label()}
						<textarea
							class="rounded border px-2 py-1 font-mono"
							rows="3"
							autocomplete="off"
							spellcheck="false"
							data-field="proton-import"
							bind:value={protonAccImportRaw}
						></textarea>
					</label>
					<button
						type="button"
						class="w-fit rounded border px-3 py-1 text-sm disabled:opacity-50"
						disabled={protonAccBusy || protonAccImportRaw.trim().length === 0}
						onclick={() => void handleProtonImport()}
					>
						{m.m_freevpn_proton_acc_action_import()}
					</button>
				</div>
			</section>
		</Card>

		{#if protonAccount}
			<Card>
				<section class="flex flex-col gap-3" data-provider="proton-servers" aria-label={m.m_freevpn_proton_servers_title()}>
					<h2 class="text-lg font-semibold">{m.m_freevpn_proton_servers_title()}</h2>
					{#if protonTunnel}
						<p class="text-sm">
							{m.m_freevpn_proton_tunnel_exists({ name: protonTunnel.name || protonTunnel.id })}
						</p>
					{:else}
						<div class="flex flex-wrap items-end gap-3">
							<label class="flex flex-col gap-1 text-sm">
								{m.m_freevpn_field_mode()}
								<select class="rounded border px-2 py-1" data-field="proton-create-mode"
								bind:value={protonCreateMode}>
									<option value="kernel">{m.m_freevpn_tunnels_mode_kernel()}</option>
									<option value="native">{m.m_freevpn_tunnels_mode_native()}</option>
								</select>
							</label>
							<label class="flex items-center gap-2 text-sm">
								<input type="checkbox" data-field="proton-create-autopilot"
								bind:checked={protonCreateAutopilot} />
								<span>{m.m_freevpn_field_enable_autopilot()}</span>
							</label>
						</div>
					{/if}
					{#if protonTunnelError}
						<p class="text-error text-sm" role="alert">{uiText(protonTunnelError)}</p>
					{/if}
					{#if protonTunnelNotice}
						<p class="text-sm" role="status">{uiText(protonTunnelNotice)}</p>
					{/if}
					{#if protonTunnelWarnings.length > 0}
						<ul class="text-sm">
							{#each protonTunnelWarnings as w, i (i)}
								<li>{m.m_freevpn_apply_warning_license({ reason: uiText(w) })}</li>
							{/each}
						</ul>
					{/if}
					{#if protonServers.length === 0}
						<p class="text-sm">{m.m_freevpn_proton_servers_none()}</p>
					{:else}
						<div class="freevpn-table-wrap">
						<table class="w-full text-sm" aria-label={m.m_freevpn_proton_servers_title()}>
							<thead>
								<tr class="text-left">
									<th>{m.m_freevpn_proton_col_server()}</th>
									<th>{m.m_freevpn_proton_col_country()}</th>
									<th>{m.m_freevpn_proton_col_load()}</th>
									<th>{m.m_freevpn_proton_col_ping()}</th>
									<th></th>
								</tr>
							</thead>
							<tbody>
								{#each protonServers as srv, idx (`${srv.endpoint}:${idx}`)}
									{@const current = protonTunnel?.endpoint === srv.endpoint}
									<tr data-proton-server={srv.endpoint} class:font-semibold={current}>
										<td>
											<div>{srv.name}</div>
											<div class="font-mono text-xs opacity-70">{srv.endpoint}</div>
										</td>
										<td>
											{srv.country || '—'}{#if srv.city} · {srv.city}{/if}
										</td>
										<td>{srv.load > 0 ? `${srv.load}%` : '—'}</td>
										<td>
											{srv.pingMs > 0
												? m.m_freevpn_ms({ ms: srv.pingMs })
												: '—'}
										</td>
										<td class="text-right">
											<button
												type="button"
												class="rounded border px-3 py-1 text-sm disabled:opacity-50"
												disabled={protonTunnelBusy || current}
												onclick={() => void applyProtonServer(srv)}
											>
												{current
													? m.m_freevpn_proton_current()
													: protonTunnel
														? m.m_freevpn_proton_action_switch()
														: m.m_freevpn_proton_action_create()}
											</button>
										</td>
									</tr>
								{/each}
							</tbody>
						</table>
						</div>
					{/if}
				</section>
			</Card>
		{/if}

		<Card>
			<section class="flex flex-col gap-4" data-provider="scanner" aria-label={m.m_freevpn_scanner_title()}>
				<h2 class="text-lg font-semibold">{m.m_freevpn_scanner_title()}</h2>
				{#if !moduleState.scannerAvailable}
					<p class="text-error text-sm" role="status">{m.m_freevpn_scanner_unavailable_hint()}</p>
				{/if}
				{#if account === null}
					<p class="text-sm">{m.m_freevpn_scanner_need_account()}</p>
				{/if}
				{#if scannerStatus.running || findJunkStatus.running}
					<p class="text-sm">{m.m_freevpn_scanner_busy_hint()}</p>
				{/if}

				<div class="flex flex-col gap-3" data-scanner-part="scan">
					<h3 class="font-semibold">{m.m_freevpn_scanner_scan_title()}</h3>
					<div class="grid gap-2 md:grid-cols-3">
						<label class="flex flex-col gap-1 text-sm">
							{m.m_freevpn_filter_protocol()}
							<select class="rounded border px-2 py-1" data-field="scan-protocol" bind:value={scanForm.filters.protocol}>
								<option value="awg">AmneziaWG</option>
								<option value="wg">WireGuard</option>
							</select>
						</label>
						<label class="flex flex-col gap-1 text-sm">
							{m.m_freevpn_scan_max_hits_label()}
							<input
								type="text"
								inputmode="numeric"
								class="rounded border px-2 py-1 font-mono"
								autocomplete="off"
								data-field="scan-max-hits"
								bind:value={scanForm.maxHits}
							/>
						</label>
						<label class="flex flex-col gap-1 text-sm">
							{m.m_freevpn_scan_max_candidates_label()}
							<input
								type="text"
								inputmode="numeric"
								class="rounded border px-2 py-1 font-mono"
								autocomplete="off"
								data-field="scan-max-candidates"
								bind:value={scanForm.maxCandidates}
							/>
						</label>
						<label class="flex flex-col gap-1 text-sm">
							{m.m_freevpn_scan_timeout_label()}
							<input
								type="text"
								inputmode="numeric"
								class="rounded border px-2 py-1 font-mono"
								autocomplete="off"
								data-field="scan-timeout-ms"
								bind:value={scanForm.timeoutMs}
							/>
						</label>
						<label class="flex flex-col gap-1 text-sm">
							{m.m_freevpn_scan_ifname_label()}
							<input
								type="text"
								class="rounded border px-2 py-1 font-mono"
								autocomplete="off"
								maxlength="15"
								data-field="scan-ifname"
								bind:value={scanForm.ifname}
							/>
						</label>
					</div>
					<label class="flex flex-col gap-1 text-sm">
						{m.m_freevpn_scan_endpoints_label()}
						<textarea
							class="rounded border px-2 py-1 font-mono"
							rows="2"
							autocomplete="off"
							spellcheck="false"
							data-field="scan-endpoints"
							bind:value={scanForm.endpoints}
						></textarea>
					</label>
					<details class="text-sm">
						<summary>{m.m_freevpn_scan_filters_title()}</summary>
						<div class="mt-2 grid gap-2 md:grid-cols-3">
							<label class="flex flex-col gap-1">
								{m.m_freevpn_filter_exclude_colos()}
								<input
									type="text"
									class="rounded border px-2 py-1 font-mono"
									autocomplete="off"
									data-field="scan-exclude-colos"
									bind:value={scanForm.filters.excludeColos}
								/>
							</label>
							<label class="flex flex-col gap-1">
								{m.m_freevpn_filter_allowed_countries()}
								<input
									type="text"
									class="rounded border px-2 py-1 font-mono"
									autocomplete="off"
									data-field="scan-allowed-countries"
									bind:value={scanForm.filters.allowedCountries}
								/>
							</label>
							<label class="flex flex-col gap-1">
								{m.m_freevpn_filter_max_rtt()}
								<input
									type="text"
									inputmode="numeric"
									class="rounded border px-2 py-1 font-mono"
									autocomplete="off"
									data-field="scan-max-rtt"
									bind:value={scanForm.filters.maxRttMs}
								/>
							</label>
							<label class="flex flex-col gap-1">
								{m.m_freevpn_filter_ports()}
								<input
									type="text"
									class="rounded border px-2 py-1 font-mono"
									autocomplete="off"
									data-field="scan-ports"
									bind:value={scanForm.filters.ports}
								/>
							</label>
							<label class="flex flex-col gap-1">
								{m.m_freevpn_filter_search_seconds()}
								<input
									type="text"
									inputmode="numeric"
									class="rounded border px-2 py-1 font-mono"
									autocomplete="off"
									data-field="scan-search-seconds"
									bind:value={scanForm.filters.searchSeconds}
								/>
							</label>
							<label class="flex items-center gap-2">
								<input
									type="checkbox"
									data-field="scan-require-telegram"
									bind:checked={scanForm.filters.requireTelegram}
								/>
								<span>{m.m_freevpn_filter_require_telegram()}</span>
							</label>
							<label class="flex items-center gap-2">
								<input type="checkbox" data-field="scan-adaptive" bind:checked={scanForm.filters.adaptive} />
								<span>{m.m_freevpn_filter_adaptive()}</span>
							</label>
						</div>
					</details>
					<div class="flex flex-wrap gap-2">
						<button
							type="button"
							data-action="scan-start"
							class="rounded border px-3 py-1 text-sm disabled:opacity-50"
							disabled={scanBusy || junkBusy || !moduleState.scannerAvailable || account === null || scannerStatus.running || findJunkStatus.running}
							onclick={() => void handleStartScan()}
						>
							{m.m_freevpn_scanner_action_start()}
						</button>
						{#if scannerStatus.running}
							<button
								type="button"
								data-action="scan-stop"
								class="rounded border px-3 py-1 text-sm disabled:opacity-50"
								disabled={scanBusy}
								onclick={() => void handleStopScan()}
							>
								{m.m_freevpn_scanner_action_stop()}
							</button>
						{/if}
					</div>
					{#if scanError}
						<p class="text-error text-sm" role="alert" data-scan-error>{uiText(scanError)}</p>
					{/if}
					{#if scanNotice}
						<p class="text-sm" role="status">{uiText(scanNotice)}</p>
					{/if}
					<div class="flex min-w-0 flex-col gap-2 rounded border p-2 text-sm" data-scan-status>
						<div class="flex flex-wrap gap-2">
							<span class="rounded border px-2 py-0.5">
								{scannerStatus.running ? m.m_freevpn_scanner_running() : m.m_freevpn_scanner_stopped()}
							</span>
							{#if scannerStatus.aborted}
								<span class="rounded border px-2 py-0.5">{m.m_freevpn_scanner_aborted()}</span>
							{/if}
						</div>
						{#if scannerStatus.running || scannerStatus.total > 0}
							<p>
								{m.m_freevpn_scanner_run_progress({
									done: scannerStatus.done,
									total: scannerStatus.total,
									hits: scannerStatus.hits.length,
								})}
							</p>
						{/if}
						{#if scannerStatus.elapsedMs > 0}
							<p>{m.m_freevpn_scanner_elapsed()}: {m.m_freevpn_ms({ ms: scannerStatus.elapsedMs })}</p>
						{/if}
						{#if scannerStatus.error}
							<p class="text-error" role="alert" data-scan-status-error>
								{boundedDisplayText(scannerStatus.error)}
							</p>
						{/if}
						{#if scannerStatus.hits.length > 0}
							<h4 class="font-semibold">{m.m_freevpn_scanner_hits_title()}</h4>
							{#if hiddenScanHits > 0}
								<p class="text-xs opacity-80">
									{m.m_freevpn_bounded_showing({
										shown: visibleScanHits.length,
										total: scannerStatus.hits.length,
									})}
								</p>
							{/if}
							<div class="freevpn-table-wrap">
							<table class="w-full text-sm" aria-label={m.m_freevpn_scanner_hits_title()}>
								<thead>
									<tr class="text-left">
										<th>{m.m_freevpn_scanner_col_endpoint()}</th>
										<th>{m.m_freevpn_scanner_col_colo()}</th>
										<th>{m.m_freevpn_scanner_col_ping()}</th>
										<th>{m.m_freevpn_scanner_col_handshake()}</th>
										<th>{m.m_freevpn_scanner_col_warp()}</th>
									</tr>
								</thead>
								<tbody>
									{#each visibleScanHits as hit, idx (`${hit.endpoint}:${idx}`)}
										<tr data-scan-hit={hit.endpoint}>
											<td class="font-mono">{hit.endpoint}</td>
											<td>{hit.colo || '—'}{#if hit.loc} · {hit.loc}{/if}</td>
											<td>{hit.pingMs > 0 ? m.m_freevpn_ms({ ms: hit.pingMs }) : '—'}</td>
											<td>{hit.handshakeMs > 0 ? m.m_freevpn_ms({ ms: hit.handshakeMs }) : '—'}</td>
											<td>{hit.warp || '—'}{#if hit.tgOk} · TG{/if}</td>
										</tr>
									{/each}
								</tbody>
							</table>
							</div>
						{:else if !scannerStatus.running && scannerStatus.total > 0}
							<p>{m.m_freevpn_scanner_no_hits()}</p>
						{/if}
					</div>
				</div>

				<div class="flex flex-col gap-3 border-t pt-2" data-scanner-part="find-junk">
					<h3 class="font-semibold">{m.m_freevpn_junk_title()}</h3>
					<div class="grid gap-2 md:grid-cols-3">
						<label class="flex flex-col gap-1 text-sm">
							{m.m_freevpn_junk_i1_profile()}
							<select class="rounded border px-2 py-1" data-field="junk-i1-profile" bind:value={junkForm.i1Profile}>
								{#each FIND_JUNK_I1_PROFILES as profile (profile)}
									<option value={profile}>{profile}</option>
								{/each}
							</select>
						</label>
						<label class="flex flex-col gap-1 text-sm">
							{m.m_freevpn_awg_signature_host_preset()}
							<select class="rounded border px-2 py-1" data-field="junk-host-preset" bind:value={junkForm.hostPreset}>
								<option value="">{m.m_freevpn_junk_host_current()}</option>
								{#each FIND_JUNK_HOST_PRESETS.filter((preset) => preset !== '') as preset (preset)}
									<option value={preset}>{preset}</option>
								{/each}
							</select>
						</label>
						<label class="flex flex-col gap-1 text-sm">
							{m.m_freevpn_awg_signature_domain()}
							<input
								type="text"
								class="rounded border px-2 py-1 font-mono"
								autocomplete="off"
								spellcheck="false"
								data-field="junk-domains"
								bind:value={junkForm.domains}
							/>
						</label>
						<label class="flex flex-col gap-1 text-sm">
							{m.m_freevpn_junk_max_attempts()}
							<input
								type="text"
								inputmode="numeric"
								class="rounded border px-2 py-1 font-mono"
								autocomplete="off"
								data-field="junk-max-attempts"
								bind:value={junkForm.maxAttempts}
							/>
						</label>
						<label class="flex flex-col gap-1 text-sm">
							{m.m_freevpn_junk_threshold_pct()}
							<input
								type="text"
								inputmode="numeric"
								class="rounded border px-2 py-1 font-mono"
								autocomplete="off"
								data-field="junk-threshold-pct"
								bind:value={junkForm.thresholdPct}
							/>
						</label>
						<label class="flex flex-col gap-1 text-sm">
							{m.m_freevpn_junk_per_subnet()}
							<input
								type="text"
								inputmode="numeric"
								class="rounded border px-2 py-1 font-mono"
								autocomplete="off"
								data-field="junk-per-subnet"
								bind:value={junkForm.perSubnet}
							/>
						</label>
						<label class="flex flex-col gap-1 text-sm">
							{m.m_freevpn_scan_ifname_label()}
							<input
								type="text"
								class="rounded border px-2 py-1 font-mono"
								autocomplete="off"
								maxlength="15"
								data-field="junk-ifname"
								bind:value={junkForm.ifname}
							/>
						</label>
					</div>
					<label class="flex items-center gap-2 text-sm">
						<input type="checkbox" data-field="junk-auto-apply" bind:checked={junkForm.autoApply} />
						<span>{m.m_freevpn_junk_auto_apply()}</span>
					</label>
					<div class="flex flex-wrap gap-2">
						<button
							type="button"
							data-action="junk-start"
							class="rounded border px-3 py-1 text-sm disabled:opacity-50"
							disabled={junkBusy || scanBusy || !moduleState.scannerAvailable || account === null || scannerStatus.running || findJunkStatus.running}
							onclick={() => void handleStartFindJunk()}
						>
							{m.m_freevpn_junk_action_start()}
						</button>
						{#if findJunkStatus.running}
							<button
								type="button"
								data-action="junk-stop"
								class="rounded border px-3 py-1 text-sm disabled:opacity-50"
								disabled={junkBusy}
								onclick={() => void handleStopFindJunk()}
							>
								{m.m_freevpn_junk_action_stop()}
							</button>
						{/if}
					</div>
					{#if junkError}
						<p class="text-error text-sm" role="alert" data-junk-error>{uiText(junkError)}</p>
					{/if}
					{#if junkNotice}
						<p class="text-sm" role="status">{uiText(junkNotice)}</p>
					{/if}
					<div class="flex min-w-0 flex-col gap-2 rounded border p-2 text-sm" data-junk-status>
						<div class="flex flex-wrap gap-2">
							<span class="rounded border px-2 py-0.5">
								{findJunkStatus.running ? m.m_freevpn_scanner_running() : m.m_freevpn_scanner_stopped()}
							</span>
							{#if findJunkStatus.aborted}
								<span class="rounded border px-2 py-0.5">{m.m_freevpn_scanner_aborted()}</span>
							{/if}
							{#if findJunkStatus.applied && findJunkStatus.appliedAttempt > 0}
								<span class="rounded border px-2 py-0.5">
									{m.m_freevpn_junk_applied({ attempt: findJunkStatus.appliedAttempt })}
								</span>
							{/if}
						</div>
						{#if findJunkStatus.running || findJunkStatus.maxAttempts > 0}
							<p>
								{m.m_freevpn_junk_attempt_progress({
									attempt: findJunkStatus.attempt,
									maxAttempts: findJunkStatus.maxAttempts,
									threshold: findJunkStatus.thresholdPct,
								})}
							</p>
						{/if}
						{#if findJunkStatus.error}
							<p class="text-error" role="alert" data-junk-status-error>
								{boundedDisplayText(findJunkStatus.error)}
							</p>
						{/if}
						{#if findJunkStatus.attempts.length === 0}
							<p>{m.m_freevpn_junk_no_attempts()}</p>
						{:else}
							<h4 class="font-semibold">{m.m_freevpn_junk_attempts_title()}</h4>
							{#if visibleJunk.hidden > 0}
								<p class="text-xs opacity-80">
									{m.m_freevpn_bounded_showing({
										shown: visibleJunk.items.length,
										total: findJunkStatus.attempts.length,
									})}
								</p>
							{/if}
							<div class="freevpn-table-wrap">
							<table class="w-full text-sm" aria-label={m.m_freevpn_junk_attempts_title()}>
								<thead>
									<tr class="text-left">
										<th>{m.m_freevpn_junk_col_attempt()}</th>
										<th>{m.m_freevpn_junk_col_profile()}</th>
										<th>{m.m_freevpn_junk_col_working()}</th>
										<th>{m.m_freevpn_junk_col_pct()}</th>
										<th>{m.m_freevpn_junk_col_ping()}</th>
										<th>{m.m_freevpn_junk_col_duration()}</th>
										<th>{m.m_freevpn_col_actions()}</th>
									</tr>
								</thead>
								<tbody>
									{#each visibleJunk.items as att (att.attempt)}
										<tr data-junk-attempt={att.attempt}>
											<td>#{att.attempt}</td>
											<td>
												<div>{att.profile || '—'}</div>
												{#if att.domain}
													<div class="font-mono text-xs opacity-70">{att.domain}</div>
												{/if}
												<div class="flex flex-wrap gap-1 text-xs">
													{#if findJunkStatus.best && findJunkStatus.best.attempt === att.attempt}
														<span class="rounded border px-1">{m.m_freevpn_junk_best()}</span>
													{/if}
													{#if att.incomplete}
														<span class="rounded border px-1">{m.m_freevpn_junk_incomplete()}</span>
													{/if}
													{#if att.goodEnough}
														<span class="rounded border px-1">{m.m_freevpn_junk_good_enough()}</span>
													{/if}
												</div>
											</td>
											<td>{att.working}/{att.total}</td>
											<td>{att.pct}%</td>
											<td>{att.avgPingMs > 0 ? m.m_freevpn_ms({ ms: att.avgPingMs }) : '—'}</td>
											<td>{m.m_freevpn_ms({ ms: att.durationMs })}</td>
											<td>
												{#if findJunkStatus.applied && findJunkStatus.appliedAttempt === att.attempt}
													<span>{m.m_freevpn_junk_action_applied()}</span>
												{:else if canApplyFindJunk(findJunkStatus, att)}
													<button
														type="button"
														data-action="junk-apply"
														data-attempt={att.attempt}
														class="rounded border px-2 py-0.5 text-xs disabled:opacity-50"
														disabled={junkApplyBusy}
														onclick={() => void handleApplyJunkAttempt(att.attempt)}
													>
														{m.m_freevpn_junk_action_apply()}
													</button>
												{:else}
													<span>—</span>
												{/if}
											</td>
										</tr>
									{/each}
								</tbody>
							</table>
							</div>
						{/if}
					</div>
				</div>
			</section>
		</Card>

		<Card>
			<section class="flex flex-col gap-4" data-section="config" aria-label={m.m_freevpn_config_title()}>
				<h2 class="text-lg font-semibold">{m.m_freevpn_config_title()}</h2>

				<div class="flex flex-col gap-3">
					<h3 class="font-semibold">{m.m_freevpn_awg_title()}</h3>
					<div class="grid gap-2 md:grid-cols-2">
						<label class="flex flex-col gap-1 text-sm">
							{m.m_freevpn_awg_signature_profile()}
							<select
								class="rounded border px-2 py-1"
								data-field="awg-signature-profile"
								bind:value={awgDraft.signatureProfile}
								onchange={touchAwg}
							>
								{#each ['quic_initial', 'stun', 'dns', 'dtls', 'sip', 'none', 'custom'] as profile (profile)}
									<option value={profile}>{profile}</option>
								{/each}
							</select>
						</label>
						<label class="flex flex-col gap-1 text-sm">
							{m.m_freevpn_awg_signature_host_preset()}
							<select
								class="rounded border px-2 py-1"
								data-field="awg-host-preset"
								bind:value={awgDraft.signatureHostPreset}
								disabled={awgDraft.signatureProfile === 'none' || awgDraft.signatureProfile === 'custom'}
								onchange={touchAwg}
							>
								{#each ['default', 'ru_whitelist', 'cdn', 'custom'] as preset (preset)}
									<option value={preset}>{preset}</option>
								{/each}
							</select>
						</label>
					</div>
					{#if awgDraft.signatureProfile !== 'none' && awgDraft.signatureProfile !== 'custom'}
						<label class="flex flex-col gap-1 text-sm">
							{m.m_freevpn_awg_signature_domain()}
							<input
								type="text"
								class="rounded border px-2 py-1 font-mono"
								autocomplete="off"
								spellcheck="false"
								data-field="awg-domain"
								bind:value={awgDraft.signatureDomain}
								oninput={touchAwg}
							/>
						</label>
						{#if config && config.awg.generatedDomain}
							<p class="text-xs opacity-80">
								{m.m_freevpn_awg_generated_domain()}: <span class="font-mono">{config.awg.generatedDomain}</span>
							</p>
						{/if}
					{:else if awgDraft.signatureProfile === 'custom'}
						<p class="text-xs opacity-80">{m.m_freevpn_awg_custom_hint()}</p>
						<div class="grid gap-2 md:grid-cols-2">
							<label class="flex flex-col gap-1 text-sm">
								{m.m_freevpn_awg_i_label({ n: 1 })}
								<input
									type="text"
									class="rounded border px-2 py-1 font-mono"
									autocomplete="off"
									spellcheck="false"
									bind:value={awgDraft.i1}
									oninput={touchAwg}
								/>
							</label>
							<label class="flex flex-col gap-1 text-sm">
								{m.m_freevpn_awg_i_label({ n: 2 })}
								<input
									type="text"
									class="rounded border px-2 py-1 font-mono"
									autocomplete="off"
									spellcheck="false"
									bind:value={awgDraft.i2}
									oninput={touchAwg}
								/>
							</label>
							<label class="flex flex-col gap-1 text-sm">
								{m.m_freevpn_awg_i_label({ n: 3 })}
								<input
									type="text"
									class="rounded border px-2 py-1 font-mono"
									autocomplete="off"
									spellcheck="false"
									bind:value={awgDraft.i3}
									oninput={touchAwg}
								/>
							</label>
							<label class="flex flex-col gap-1 text-sm">
								{m.m_freevpn_awg_i_label({ n: 4 })}
								<input
									type="text"
									class="rounded border px-2 py-1 font-mono"
									autocomplete="off"
									spellcheck="false"
									bind:value={awgDraft.i4}
									oninput={touchAwg}
								/>
							</label>
							<label class="flex flex-col gap-1 text-sm">
								{m.m_freevpn_awg_i_label({ n: 5 })}
								<input
									type="text"
									class="rounded border px-2 py-1 font-mono"
									autocomplete="off"
									spellcheck="false"
									bind:value={awgDraft.i5}
									oninput={touchAwg}
								/>
							</label>
						</div>
					{/if}
					<div class="grid gap-2 md:grid-cols-4">
						<label class="flex flex-col gap-1 text-sm">
							{m.m_freevpn_awg_jc()}
							<input
								type="text"
								inputmode="numeric"
								class="rounded border px-2 py-1 font-mono"
								autocomplete="off"
								data-field="awg-jc"
								bind:value={awgDraft.jc}
								oninput={touchAwg}
							/>
						</label>
						<label class="flex flex-col gap-1 text-sm">
							{m.m_freevpn_awg_jmin()}
							<input
								type="text"
								inputmode="numeric"
								class="rounded border px-2 py-1 font-mono"
								autocomplete="off"
								data-field="awg-jmin"
								bind:value={awgDraft.jmin}
								oninput={touchAwg}
							/>
						</label>
						<label class="flex flex-col gap-1 text-sm">
							{m.m_freevpn_awg_jmax()}
							<input
								type="text"
								inputmode="numeric"
								class="rounded border px-2 py-1 font-mono"
								autocomplete="off"
								data-field="awg-jmax"
								bind:value={awgDraft.jmax}
								oninput={touchAwg}
							/>
						</label>
						<label class="flex flex-col gap-1 text-sm">
							{m.m_freevpn_awg_content_padding()}
							<input
								type="text"
								inputmode="numeric"
								class="rounded border px-2 py-1 font-mono"
								autocomplete="off"
								data-field="awg-content-padding"
								bind:value={awgDraft.contentPadding}
								oninput={touchAwg}
							/>
						</label>
					</div>
					<div class="flex flex-wrap gap-4 text-sm">
						<label class="flex items-center gap-2">
							<input type="checkbox" data-field="awg-timing-jitter"
							bind:checked={awgDraft.timingJitter} onchange={touchAwg} />
							<span>{m.m_freevpn_awg_timing_jitter()}</span>
						</label>
						<label class="flex items-center gap-2">
							<input type="checkbox" data-field="awg-random-trailers"
							bind:checked={awgDraft.randomTrailers} onchange={touchAwg} />
							<span>{m.m_freevpn_awg_random_trailers()}</span>
						</label>
						<label class="flex items-center gap-2">
							<input type="checkbox" data-field="awg-disable-cookies"
							bind:checked={awgDraft.disableCookies} onchange={touchAwg} />
							<span>{m.m_freevpn_awg_disable_cookies()}</span>
						</label>
					</div>
					{#if configError}
						<p class="text-error text-sm" role="alert">{uiText(configError)}</p>
					{/if}
					{#if configNotice}
						<p class="text-sm" role="status">{uiText(configNotice)}</p>
					{/if}
					<button
						type="button"
						class="w-fit rounded border px-3 py-1 text-sm disabled:opacity-50"
						disabled={configSaving || !awgDirty}
						onclick={() => void saveAwgConfig()}
					>
						{m.m_freevpn_config_save()}
					</button>
				</div>

				<div class="flex flex-col gap-3 border-t pt-2">
					<h3 class="font-semibold">{m.m_freevpn_profiles_title()}</h3>
					<div class="flex flex-wrap items-center gap-4 text-sm">
						<span>{m.m_freevpn_profiles_mode()}</span>
						<label class="flex items-center gap-2">
							<input
								type="radio"
								name="freevpn-profile-mode"
								value="single"
								checked={config?.profileMode !== 'multi'}
								disabled={profileBusy || !config}
								onchange={onProfileModeChange}
							/>
							<span>{m.m_freevpn_profiles_mode_single()}</span>
						</label>
						<label class="flex items-center gap-2">
							<input
								type="radio"
								name="freevpn-profile-mode"
								value="multi"
								checked={config?.profileMode === 'multi'}
								disabled={profileBusy || !config}
								onchange={onProfileModeChange}
							/>
							<span>{m.m_freevpn_profiles_mode_multi()}</span>
						</label>
						<label class="flex items-center gap-2">
							<input
								type="checkbox"
								data-field="profile-auto-rename"
								checked={config?.autoRename !== false}
								disabled={profileBusy || !config}
								onchange={onAutoRenameChange}
							/>
							<span>{m.m_freevpn_profiles_auto_rename()}</span>
						</label>
					</div>
					{#if profilesError}
						<p class="text-error text-sm" role="alert">{uiText(profilesError)}</p>
					{/if}
					{#if profilesNotice}
						<p class="text-sm" role="status">{uiText(profilesNotice)}</p>
					{/if}
					<div class="flex flex-wrap gap-2">
						<button
							type="button"
							class="rounded border px-3 py-1 text-sm disabled:opacity-50"
							disabled={profileBusy || selectableProfileTargets.length === 0}
							onclick={openNewProfile}
						>
							{m.m_freevpn_profiles_add()}
						</button>
					</div>
					{#if selectableProfileTargets.length === 0}
						<p class="text-xs opacity-80">{m.m_freevpn_profiles_no_targets()}</p>
					{/if}
					{#if profiles.length === 0}
						<p class="text-sm">{m.m_freevpn_profiles_empty()}</p>
					{:else}
						<div class="freevpn-table-wrap">
						<table class="w-full text-sm" aria-label={m.m_freevpn_profiles_title()}>
							<thead>
								<tr class="text-left">
									<th>{m.m_freevpn_profiles_enabled_label()}</th>
									<th>{m.m_freevpn_profiles_name()}</th>
									<th>{m.m_freevpn_field_target()}</th>
									<th>{m.m_freevpn_col_actions()}</th>
								</tr>
							</thead>
							<tbody>
								{#each profiles as p, idx (p.id || `${idx}`)}
									{@const target = targets.find((t) => t.mode === p.targetMode && t.id === p.targetId)}
									<tr data-profile={p.id}>
										<td>
											<input
												type="checkbox"
												checked={p.enabled}
												disabled={profileBusy || p.id.length === 0}
												aria-label={`${m.m_freevpn_profiles_enabled_label()}: ${p.name || p.id}`}
												onchange={(e) => onProfileToggle(e, p.id, p.enabled)}
											/>
										</td>
										<td>
											<button
												type="button"
												class="underline disabled:opacity-50"
												disabled={profileBusy}
												onclick={() => openEditProfile(p.id)}
											>
												{p.name || p.id || '—'}
											</button>
										</td>
										<td>
											{target
												? `${target.name || target.id} (${modeText(target.mode)})`
												: p.targetId
													? `${p.targetId} (${modeText(p.targetMode)})`
													: '—'}
										</td>
										<td class="flex flex-wrap gap-2">
											<button
												type="button"
												class="rounded border px-2 py-0.5 text-xs disabled:opacity-50"
												disabled={profileBusy}
												onclick={() => openEditProfile(p.id)}
											>
												{m.m_freevpn_profiles_edit()}
											</button>
											<button
												type="button"
												class="rounded border px-2 py-0.5 text-xs disabled:opacity-50"
												disabled={profileBusy}
												onclick={() => askDeleteProfile(p.id)}
											>
												{m.m_freevpn_profiles_delete()}
											</button>
										</td>
									</tr>
								{/each}
							</tbody>
						</table>
						</div>
					{/if}
					{#if profileConfirmDeleteId !== null}
						<div
							class="flex flex-col gap-2 rounded border p-2"
							role="alertdialog"
							aria-label={m.m_freevpn_profiles_confirm_delete_title()}
						>
							<p class="font-medium">{m.m_freevpn_profiles_confirm_delete_title()}</p>
							<p class="text-sm">
								{m.m_freevpn_profiles_confirm_delete_text({ name: profileNameById(profileConfirmDeleteId) })}
							</p>
							<div class="flex flex-wrap gap-2">
								<button
									type="button"
									class="rounded border px-3 py-1 text-sm disabled:opacity-50"
									disabled={profileBusy}
									onclick={() => void confirmDeleteProfile()}
								>
									{m.m_freevpn_action_delete()}
								</button>
								<button
									type="button"
									class="rounded border px-3 py-1 text-sm disabled:opacity-50"
									disabled={profileBusy}
									onclick={() => {
										profileConfirmDeleteId = null;
									}}
								>
									{m.m_freevpn_action_cancel()}
								</button>
							</div>
						</div>
					{/if}
					{#if profileFormOpen}
						<form
							class="flex flex-col gap-2 rounded border p-2"
							onsubmit={(e) => {
								e.preventDefault();
								void saveProfile();
							}}
						>
							<h4 class="font-semibold">
								{editingProfileIndex === null
									? m.m_freevpn_profiles_add()
									: m.m_freevpn_profiles_edit()}
							</h4>
							<label class="flex flex-col gap-1 text-sm">
								{m.m_freevpn_profiles_name()}
								<input
									type="text"
									class="rounded border px-2 py-1"
									autocomplete="off"
									data-field="profile-name"
									bind:value={profileDraft.name}
								/>
							</label>
							<label class="flex flex-col gap-1 text-sm">
								{m.m_freevpn_field_target()}
								<select class="rounded border px-2 py-1" data-field="profile-target"
									bind:value={profileDraft.targetKey}>
									<option value="">—</option>
									{#each selectableProfileTargets as t (`${t.mode}:${t.id}`)}
										<option value={targetKey(t)}>
											{t.name || t.id} ({modeText(t.mode)}
											{t.isProton
												? `, ${m.m_freevpn_tunnels_provider_proton()}`
												: `, ${m.m_freevpn_tunnels_provider_warp()}`})
										</option>
									{/each}
								</select>
							</label>
							<label class="flex items-center gap-2 text-sm">
								<input type="checkbox" data-field="profile-enabled"
								bind:checked={profileDraft.enabled} />
								<span>{m.m_freevpn_profiles_enabled_label()}</span>
							</label>
							<div class="grid gap-2 md:grid-cols-2">
								<label class="flex flex-col gap-1 text-sm">
									{m.m_freevpn_filter_protocol()}
									<select class="rounded border px-2 py-1" data-field="profile-filter-protocol"
										bind:value={profileDraft.filters.protocol}>
										<option value="awg">AmneziaWG</option>
										<option value="wg">WireGuard</option>
									</select>
								</label>
								<label class="flex flex-col gap-1 text-sm">
									{m.m_freevpn_filter_exclude_colos()}
									<input
										type="text"
										class="rounded border px-2 py-1 font-mono"
										autocomplete="off"
										data-field="profile-filter-exclude-colos"
										bind:value={profileDraft.filters.excludeColos}
									/>
								</label>
								<label class="flex flex-col gap-1 text-sm">
									{m.m_freevpn_filter_allowed_countries()}
									<input
										type="text"
										class="rounded border px-2 py-1 font-mono"
										autocomplete="off"
										data-field="profile-filter-countries"
										bind:value={profileDraft.filters.allowedCountries}
									/>
								</label>
								<label class="flex flex-col gap-1 text-sm">
									{m.m_freevpn_filter_max_rtt()}
									<input
										type="text"
										inputmode="numeric"
										class="rounded border px-2 py-1 font-mono"
										autocomplete="off"
										data-field="profile-filter-max-rtt"
										bind:value={profileDraft.filters.maxRttMs}
									/>
								</label>
								<label class="flex flex-col gap-1 text-sm">
									{m.m_freevpn_filter_max_candidates()}
									<input
										type="text"
										inputmode="numeric"
										class="rounded border px-2 py-1 font-mono"
										autocomplete="off"
										data-field="profile-filter-max-candidates"
										bind:value={profileDraft.filters.maxCandidates}
									/>
								</label>
								<label class="flex flex-col gap-1 text-sm">
									{m.m_freevpn_filter_ports()}
									<input
										type="text"
										class="rounded border px-2 py-1 font-mono"
										autocomplete="off"
										data-field="profile-filter-ports"
										bind:value={profileDraft.filters.ports}
									/>
								</label>
								<label class="flex flex-col gap-1 text-sm">
									{m.m_freevpn_filter_search_seconds()}
									<input
										type="text"
										inputmode="numeric"
										class="rounded border px-2 py-1 font-mono"
										autocomplete="off"
										data-field="profile-filter-search-seconds"
										bind:value={profileDraft.filters.searchSeconds}
									/>
								</label>
							</div>
							<label class="flex items-center gap-2 text-sm">
								<input type="checkbox" data-field="profile-filter-telegram"
								bind:checked={profileDraft.filters.requireTelegram} />
								<span>{m.m_freevpn_filter_require_telegram()}</span>
							</label>
							<label class="flex items-center gap-2 text-sm">
								<input type="checkbox" data-field="profile-filter-adaptive"
								bind:checked={profileDraft.filters.adaptive} />
								<span>{m.m_freevpn_filter_adaptive()}</span>
							</label>
							{#if profileFormError}
								<p class="text-error text-sm" role="alert">{uiText(profileFormError)}</p>
							{/if}
							<div class="flex flex-wrap gap-2">
								<button
									type="submit"
									class="rounded border px-3 py-1 text-sm disabled:opacity-50"
									disabled={profileBusy}
								>
									{m.m_freevpn_profiles_save()}
								</button>
								<button
									type="button"
									class="rounded border px-3 py-1 text-sm disabled:opacity-50"
									disabled={profileBusy}
									onclick={closeProfileForm}
								>
									{m.m_freevpn_action_cancel()}
								</button>
							</div>
						</form>
					{/if}
				</div>
			</section>
		</Card>

		<Card>
			<div class="flex flex-col gap-4">
				<section class="flex flex-col gap-2" data-section="history" aria-label={m.m_freevpn_history_title()}>
					<h2 class="text-lg font-semibold">{m.m_freevpn_history_title()}</h2>
					{#if historyError}
						<p class="text-error text-sm" role="alert">{uiText(historyError)}</p>
					{/if}
					{#if historyNotice}
						<p class="text-sm" role="status">{uiText(historyNotice)}</p>
					{/if}
					{#if history.length === 0}
						<p class="text-sm">{m.m_freevpn_history_empty()}</p>
					{:else}
						<div class="flex flex-wrap gap-2">
							<button
								type="button"
								class="rounded border px-3 py-1 text-sm disabled:opacity-50"
								disabled={historyBusy}
								onclick={() => {
									historyConfirm = true;
								}}
							>
								{m.m_freevpn_history_clear()}
							</button>
						</div>
						{#if historyConfirm}
							<div
								class="flex flex-col gap-2 rounded border p-2"
								role="alertdialog"
								aria-label={m.m_freevpn_history_confirm_title()}
							>
								<p class="font-medium">{m.m_freevpn_history_confirm_title()}</p>
								<p class="text-sm">{m.m_freevpn_history_confirm_text()}</p>
								<div class="flex flex-wrap gap-2">
									<button
										type="button"
										class="rounded border px-3 py-1 text-sm disabled:opacity-50"
										disabled={historyBusy}
										onclick={() => void handleClearHistory()}
									>
										{m.m_freevpn_history_confirm_clear_action()}
									</button>
									<button
										type="button"
										class="rounded border px-3 py-1 text-sm disabled:opacity-50"
										disabled={historyBusy}
										onclick={() => {
											historyConfirm = false;
										}}
									>
										{m.m_freevpn_action_cancel()}
									</button>
								</div>
							</div>
						{/if}
						<div class="freevpn-table-wrap">
						<table class="w-full text-sm" aria-label={m.m_freevpn_history_title()}>
							<thead>
								<tr class="text-left">
									<th>{m.m_freevpn_history_col_time()}</th>
									<th>{m.m_freevpn_history_col_profile()}</th>
									<th>{m.m_freevpn_history_col_endpoints()}</th>
									<th>{m.m_freevpn_history_col_colo()}</th>
									<th>{m.m_freevpn_history_col_result()}</th>
								</tr>
							</thead>
							<tbody>
								{#each history.slice(0, 20) as ev, i (`${ev.atUnix}:${ev.profileId}:${i}`)}
									<tr>
										<td>{timestampText(ev.atUnix)}</td>
										<td>{ev.profileName || ev.profileId || '—'}</td>
										<td class="font-mono text-xs">
											{ev.oldEndpoint || '—'} → {ev.newEndpoint || '—'}
										</td>
										<td>{ev.colo || ev.loc || '—'}</td>
										<td>
											{ev.ok
												? m.m_freevpn_history_result_ok()
												: m.m_freevpn_history_result_fail()}
											· {uiText(historyReasonText(ev.reason))}
										</td>
									</tr>
								{/each}
							</tbody>
						</table>
						</div>
					{/if}
				</section>

				<section class="flex flex-col gap-2 border-t pt-2" data-section="stats" aria-label={m.m_freevpn_stats_title()}>
					<h2 class="text-lg font-semibold">{m.m_freevpn_stats_title()}</h2>
					{#if statsError}
						<p class="text-error text-sm" role="alert">{uiText(statsError)}</p>
					{/if}
					{#if statsNotice}
						<p class="text-sm" role="status">{uiText(statsNotice)}</p>
					{/if}
					{#if statsEntries.length === 0}
						<p class="text-sm">{m.m_freevpn_stats_empty()}</p>
					{:else}
						<div class="flex flex-wrap gap-2">
							<button
								type="button"
								class="rounded border px-3 py-1 text-sm disabled:opacity-50"
								disabled={statsBusy}
								onclick={() => {
									statsConfirm = true;
								}}
							>
								{m.m_freevpn_stats_reset()}
							</button>
						</div>
						{#if statsConfirm}
							<div
								class="flex flex-col gap-2 rounded border p-2"
								role="alertdialog"
								aria-label={m.m_freevpn_stats_confirm_reset_title()}
							>
								<p class="font-medium">{m.m_freevpn_stats_confirm_reset_title()}</p>
								<p class="text-sm">{m.m_freevpn_stats_confirm_reset_text()}</p>
								<div class="flex flex-wrap gap-2">
									<button
										type="button"
										class="rounded border px-3 py-1 text-sm disabled:opacity-50"
										disabled={statsBusy}
										onclick={() => void handleResetStats()}
									>
										{m.m_freevpn_stats_confirm_reset_action()}
									</button>
									<button
										type="button"
										class="rounded border px-3 py-1 text-sm disabled:opacity-50"
										disabled={statsBusy}
										onclick={() => {
											statsConfirm = false;
										}}
									>
										{m.m_freevpn_action_cancel()}
									</button>
								</div>
							</div>
						{/if}
						<div class="freevpn-table-wrap">
						<table class="w-full text-sm" aria-label={m.m_freevpn_stats_title()}>
							<thead>
								<tr class="text-left">
									<th>{m.m_freevpn_stats_profile()}</th>
									<th>{m.m_freevpn_stats_checks()}</th>
									<th>{m.m_freevpn_stats_swaps()}</th>
									<th>{m.m_freevpn_stats_latency()}</th>
									<th>{m.m_freevpn_stats_endpoint()}</th>
								</tr>
							</thead>
							<tbody>
								{#each statsEntries as st (st.profileId)}
									<tr>
										<td>{profileNameById(st.profileId)}</td>
										<td>{st.checksOk}/{st.checksTotal}</td>
										<td>{st.swapsOk}/{st.swapsFail}</td>
										<td>
											{st.minLatencyMs > 0
												? m.m_freevpn_ms({ ms: st.minLatencyMs })
												: '—'}
											/
											{st.avgLatencyMs > 0
												? m.m_freevpn_ms({ ms: st.avgLatencyMs })
												: '—'}
											/
											{st.maxLatencyMs > 0
												? m.m_freevpn_ms({ ms: st.maxLatencyMs })
												: '—'}
										</td>
										<td class="font-mono text-xs">{st.currentEndpoint || '—'}</td>
									</tr>
								{/each}
							</tbody>
						</table>
						</div>
					{/if}
				</section>
			</div>
		</Card>
	{/if}

</PageContainer>

<style>
	.freevpn-table-wrap {
		width: 100%;
		min-width: 0;
		overflow-x: auto;
		-webkit-overflow-scrolling: touch;
	}
</style>
