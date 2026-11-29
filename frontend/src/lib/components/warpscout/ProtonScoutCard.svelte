<script lang="ts">
	import {
		Activity,
		AlertTriangle,
		ChevronDown,
		Download,
		HelpCircle,
		Plus,
		RefreshCcw,
		Repeat,
		Search,
		Shield,
		Trash2,
		Zap,
	} from 'lucide-svelte';
	import { api } from '$lib/api/client';
	import { Button, ConfirmModal, Dropdown, Modal, SegmentedControl } from '$lib/components/ui';
	import type { DropdownOption, SegmentedOption } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import type {
		ProtonServer,
		ProtonState,
		WarpAWGParams,
		WarpProtocol,
		WarpRouteRef,
		WarpTargetMode,
		WarpTunnelRef,
	} from '$lib/types/warpscout';
	import {
		LIMITS,
		countryFlag,
		countryNameRu,
		formatTime,
		latencyTone,
		modeLabel,
		parseGoTime,
		protonLoadTone,
		sanitizeInt,
		targetDisabledReason,
		targetKey,
		targetSelectableFor,
		warpErrorMessage,
	} from './warpscoutUi';

	interface Props {
		proton: ProtonState;
		targets: WarpTunnelRef[];
		routes?: WarpRouteRef[];
		usedIpv4?: string[];
		scanInterface?: string;
		routeSummary?: string;
		globalAwg?: WarpAWGParams;
		autopilotLocked?: boolean;
		supportsAsc3?: boolean;
		supportsKernelAwg31?: boolean;
		onchanged: () => void | Promise<void>;
		ontargetschanged: () => void | Promise<void>;
	}

	let {
		proton,
		targets,
		routes = [],
		usedIpv4 = [],
		scanInterface = '',
		routeSummary = 'Основной WAN',
		globalAwg,
		autopilotLocked = false,
		supportsAsc3 = false,
		supportsKernelAwg31 = false,
		onchanged,
		ontargetschanged,
	}: Props = $props();

	const DEFAULT_PORTS = [51820, 443, 4500, 500, 1194, 80, 88, 123, 1224, 4569, 5060];
	const ports = $derived(proton.ports?.length ? proton.ports : DEFAULT_PORTS);
	const servers = $derived(proton.servers ?? []);
	const onlineServers = $derived(servers.filter((s) => s.status !== 0));
	const account = $derived(proton.account ?? null);

	let guideOpen = $state(false);
	let busy = $state(false);
	let pinging = $state(false);
	let confirmReissue = $state(false);
	let confirmDelete = $state(false);

	let countryFilter = $state('ALL');
	let searchQuery = $state('');
	let selectedPort = $state(51820);

	const countries = $derived.by(() => {
		const map = new Map<string, { count: number; minPingMs: number }>();
		for (const s of onlineServers) {
			const cc = (s.exitCountry || '').toUpperCase();
			if (!cc) continue;
			const p = s.pingMs && s.pingMs > 0 ? s.pingMs : 0;
			const prev = map.get(cc);
			if (!prev) {
				map.set(cc, { count: 1, minPingMs: p });
			} else {
				prev.count += 1;
				if (p > 0 && (prev.minPingMs === 0 || p < prev.minPingMs)) {
					prev.minPingMs = p;
				}
			}
		}
		return [...map.entries()]
			.sort((a, b) => {
				const pa = a[1].minPingMs;
				const pb = b[1].minPingMs;
				if ((pa > 0) !== (pb > 0)) return pa > 0 ? -1 : 1;
				if (pa > 0 && pb > 0 && pa !== pb) return pa - pb;
				return a[0].localeCompare(b[0]);
			})
			.map(([code, info]) => ({ code, count: info.count, minPingMs: info.minPingMs }));
	});

	$effect(() => {
		if (countryFilter !== 'ALL' && !countries.some((c) => c.code === countryFilter)) {
			countryFilter = 'ALL';
		}
	});

	const filteredServers = $derived.by(() => {
		const q = searchQuery.trim().toLowerCase();
		return onlineServers.filter((s) => {
			if (countryFilter !== 'ALL' && s.exitCountry.toUpperCase() !== countryFilter) return false;
			if (q) {
				const hay = `${s.name} ${s.city ?? ''} ${s.exitCountry} ${countryNameRu(s.exitCountry)} ${s.entryIp}`.toLowerCase();
				if (!hay.includes(q)) return false;
			}
			return true;
		});
	});

	const outerWarpTargets = $derived(targets.filter((t) => t.isWarp && !t.protected && !t.viaIface));
	const protonTargets = $derived(targets.filter((t) => targetSelectableFor(t, 'proton')));
	const anyProtonTarget = $derived(protonTargets.length > 0);
	const hasAddressCollision = $derived(
		usedIpv4.includes('10.2.0.2') || targets.some((t) => (t.addressV4 ?? '').split('/')[0] === '10.2.0.2'),
	);

	function preferredFetchIface(): string {
		if (scanInterface.trim()) return scanInterface.trim();
		const upWarp = routes.find((r) => r.kind === 'warp' && r.up);
		return upWarp?.name ?? '';
	}

	async function connectProton(): Promise<void> {
		busy = true;
		try {
			await api.warpscoutProtonConnect({ ifname: preferredFetchIface() || undefined });
			notifications.success('ProtonVPN Free подключён, серверы загружены');
			await onchanged();
		} catch (e) {
			notifications.error(warpErrorMessage(e));
		} finally {
			busy = false;
		}
	}

	async function refreshServers(): Promise<void> {
		if (busy || pinging) return;
		busy = true;
		try {
			await api.warpscoutProtonServers({ ifname: preferredFetchIface() || undefined });
			notifications.success('Список серверов ProtonVPN обновлён');
			await onchanged();
		} catch (e) {
			notifications.error(warpErrorMessage(e));
		} finally {
			busy = false;
		}
	}

	async function pingServers(): Promise<void> {
		if (busy || pinging) return;
		pinging = true;
		try {
			const st = await api.warpscoutProtonPing({ ifname: preferredFetchIface() || undefined });
			const measured = (st.servers ?? []).filter((s) => s.status !== 0 && (s.pingMs ?? 0) > 0).length;
			notifications.success(
				measured > 0
					? `Пинг замерен для ${measured} серверов ProtonVPN`
					: 'Замер пинга серверов ProtonVPN выполнен',
			);
			await onchanged();
		} catch (e) {
			notifications.error(warpErrorMessage(e));
		} finally {
			pinging = false;
		}
	}

	async function reissueProton(): Promise<void> {
		if (busy || pinging) return;
		busy = true;
		try {
			await api.warpscoutProtonReissue({ ifname: preferredFetchIface() || undefined });
			notifications.success('Ключи и сертификат ProtonVPN перевыпущены');
			confirmReissue = false;
			await onchanged();
		} catch (e) {
			notifications.error(warpErrorMessage(e));
		} finally {
			busy = false;
		}
	}

	async function deleteProton(): Promise<void> {
		if (busy || pinging) return;
		busy = true;
		try {
			await api.warpscoutProtonDelete();
			notifications.success('Учётная запись ProtonVPN удалена');
			confirmDelete = false;
			await onchanged();
		} catch (e) {
			notifications.error(warpErrorMessage(e));
		} finally {
			busy = false;
		}
	}

	let exportingId = $state('');

	async function exportServerConf(srv: ProtonServer): Promise<void> {
		if (exportingId) return;
		exportingId = srv.id;
		try {
			const res = await api.warpscoutProtonExport({
				serverId: srv.id,
				serverName: srv.name,
				port: selectedPort,
				protocol: 'awg',
			});
			const blob = new Blob([res.content], { type: 'text/plain;charset=utf-8' });
			const url = URL.createObjectURL(blob);
			const a = document.createElement('a');
			a.href = url;
			a.download = res.filename || 'proton.conf';
			document.body.appendChild(a);
			a.click();
			a.remove();
			URL.revokeObjectURL(url);
			notifications.success(`Скачан ${res.filename}`);
		} catch (e) {
			notifications.error(warpErrorMessage(e));
		} finally {
			exportingId = '';
		}
	}

	// ── Применение / Создание / Подмена ──
	let applying = $state(false);
	let applyError = $state('');

	// Модалка создания
	let createOpen = $state(false);
	let createServer = $state<ProtonServer | null>(null);
	let createCountry = $state('');
	let createName = $state('');
	let createPort = $state(51820);
	let createVia = $state('');
	let createMode = $state<WarpTargetMode>('native');
	let createProtocol = $state<WarpProtocol>('awg');
	let createMaxRttMs = $state(0);
	let createAutopilot = $state(true);

	const createViaOptions = $derived<DropdownOption[]>([
		...outerWarpTargets.map((t) => ({
			value: targetKey(t.mode, t.id),
			label: `Через WARP «${t.name}»${t.iface ? ` (${t.iface})` : ''} — каскад`,
			description: `${t.endpoint || 'endpoint не задан'}${t.running ? '' : ' · выключен'} · MTU 1220`,
		})),
		{
			value: '',
			label: 'Напрямую через провайдера (без WARP)',
			description: 'Использует AWG-маскировку для обхода ТСПУ · MTU 1280',
		},
	]);

	const selectedOuterTarget = $derived(
		createVia ? outerWarpTargets.find((t) => targetKey(t.mode, t.id) === createVia) : undefined,
	);
	const viaLost = $derived(createVia !== '' && !selectedOuterTarget);

	const modeOptions = $derived<SegmentedOption<WarpTargetMode>[]>([
		{ value: 'kernel', label: 'Kernel AWG', disabled: createVia !== '' },
		{ value: 'native', label: 'Native WG', disabled: createProtocol === 'wg' },
		{ value: 'system', label: 'Системный' },
	]);

	const protocolOptions: SegmentedOption<WarpProtocol>[] = [
		{ value: 'awg', label: 'AmneziaWG' },
		{ value: 'wg', label: 'WireGuard' },
	];

	function onCreateViaChange(nextVia: string): void {
		createVia = nextVia;
		if (nextVia !== '' && createMode === 'kernel') {
			createMode = createProtocol === 'wg' ? 'system' : 'native';
		}
	}

	function onCreateProtocolChange(nextProto: WarpProtocol): void {
		createProtocol = nextProto;
		if (nextProto === 'wg' && createMode === 'native') {
			createMode = createVia !== '' ? 'system' : 'kernel';
		}
	}

	function pickDefaultOuterWarp(): string {
		const activeRouteWarp = routes.find((r) => r.kind === 'warp' && r.name === scanInterface.trim());
		if (activeRouteWarp?.tunnelMode && activeRouteWarp?.tunnelId) {
			const k = targetKey(activeRouteWarp.tunnelMode, activeRouteWarp.tunnelId);
			if (outerWarpTargets.some((t) => targetKey(t.mode, t.id) === k)) return k;
		}
		const runningWarp = outerWarpTargets.find((t) => t.running);
		if (runningWarp) return targetKey(runningWarp.mode, runningWarp.id);
		return outerWarpTargets[0] ? targetKey(outerWarpTargets[0].mode, outerWarpTargets[0].id) : '';
	}

	function openCreate(srv: ProtonServer | null): void {
		createOpen = true;
		createServer = srv;
		applyError = '';
		createPort = selectedPort;
		const cc = srv ? srv.exitCountry : countryFilter !== 'ALL' ? countryFilter : '';
		createCountry = cc;
		createName = srv
			? `Proton ${srv.name.replace('-FREE#', ' ')}`
			: cc
				? `Proton ${cc}`
				: 'ProtonVPN';
		createVia = pickDefaultOuterWarp();
		if (createVia) {
			createMode = 'native';
			createProtocol = 'awg';
		} else {
			createMode = 'kernel';
			createProtocol = 'awg';
		}
		createMaxRttMs = 0;
		createAutopilot = !autopilotLocked;
	}

	async function submitCreate(): Promise<void> {
		if (viaLost) return;
		applying = true;
		applyError = '';
		const enableAutopilot = createAutopilot && !autopilotLocked;
		try {
			const res = await api.warpscoutProtonApply({
				action: 'create',
				serverId: createServer?.id || undefined,
				exitCountry: createServer?.exitCountry || createCountry || undefined,
				port: createPort,
				mode: createMode,
				name: createName.trim() || undefined,
				protocol: createProtocol,
				viaMode: selectedOuterTarget?.mode,
				viaId: selectedOuterTarget?.id,
				ifname: !createVia ? scanInterface.trim() || undefined : undefined,
				enableAutopilot,
				filters: {
					protocol: createProtocol,
					excludeColos: [],
					allowedCountries: createCountry ? [createCountry] : [],
					maxRttMs: sanitizeInt(createMaxRttMs, LIMITS.maxRttMs),
					requireTelegram: false,
					ports: [createPort],
				},
			});
			const name = res.tunnel?.name || createName;
			const pingSuffix = res.pingMs && res.pingMs > 0 ? ` (${res.pingMs} мс)` : '';
			notifications.success(
				enableAutopilot && res.profileId
					? `Туннель «${name}» создан${pingSuffix}, автопилот включён`
					: `Туннель «${name}» создан${pingSuffix}`,
			);
			createOpen = false;
			await Promise.all([onchanged(), ontargetschanged()]);
		} catch (e) {
			applyError = warpErrorMessage(e);
			notifications.error(applyError);
		} finally {
			applying = false;
		}
	}

	// Модалка подмены сервера
	type SwapProtocolChoice = 'keep' | WarpProtocol;
	const swapProtocolOptions: SegmentedOption<SwapProtocolChoice>[] = [
		{ value: 'keep', label: 'Как сейчас' },
		{ value: 'awg', label: 'AmneziaWG' },
		{ value: 'wg', label: 'WireGuard' },
	];

	let swapOpen = $state(false);
	let swapServer = $state<ProtonServer | null>(null);
	let swapTarget = $state('');
	let swapPort = $state(51820);
	let swapProtocol = $state<SwapProtocolChoice>('keep');
	let swapAutopilot = $state(false);

	const swapOptions = $derived<DropdownOption[]>(
		targets.map((t) => ({
			value: targetKey(t.mode, t.id),
			label: `${t.name}${t.iface ? ` (${t.iface})` : ''}`,
			description: targetSelectableFor(t, 'proton')
				? `${t.endpoint || 'endpoint не задан'}${t.viaLabel ? ` · через ${t.viaLabel}` : ''}${t.running ? '' : ' · выключен'}`
				: targetDisabledReason(t, 'proton'),
			disabled: !targetSelectableFor(t, 'proton'),
			group: modeLabel(t.mode),
		})),
	);

	const selectedSwapTarget = $derived(
		targets.find((x) => targetKey(x.mode, x.id) === swapTarget),
	);
	const swapTargetSelectable = $derived(
		!!selectedSwapTarget && targetSelectableFor(selectedSwapTarget, 'proton'),
	);
	const swapTargetLost = $derived(swapTarget !== '' && !swapTargetSelectable);
	const swapProtoIncompatible = $derived(
		swapProtocol === 'wg' && selectedSwapTarget?.mode === 'native',
	);

	function openSwap(srv: ProtonServer | null): void {
		swapOpen = true;
		swapServer = srv;
		applyError = '';
		swapPort = selectedPort;
		const first = protonTargets[0];
		swapTarget = first ? targetKey(first.mode, first.id) : '';
		swapProtocol = 'keep';
		swapAutopilot = false;
	}

	async function submitSwap(): Promise<void> {
		if (!swapTargetSelectable || swapProtoIncompatible) return;
		const t = selectedSwapTarget;
		if (!t) return;
		applying = true;
		applyError = '';
		const enableAutopilot = swapAutopilot && !autopilotLocked;
		const protoReq: WarpProtocol | undefined = swapProtocol === 'keep' ? undefined : swapProtocol;
		try {
			const cc = swapServer?.exitCountry || (countryFilter !== 'ALL' ? countryFilter : '');
			const res = await api.warpscoutProtonApply({
				action: 'swap',
				serverId: swapServer?.id || undefined,
				exitCountry: cc || undefined,
				port: swapPort,
				mode: t.mode,
				targetId: t.id,
				protocol: protoReq,
				enableAutopilot,
				filters: enableAutopilot
					? {
							protocol: protoReq,
							excludeColos: [],
							allowedCountries: cc ? [cc] : [],
							maxRttMs: 0,
							requireTelegram: false,
							ports: [swapPort],
						}
					: undefined,
			});
			const nextName = res.tunnel?.name || t.name;
			const pingSuffix = res.pingMs && res.pingMs > 0 ? ` (${res.pingMs} мс)` : '';
			notifications.success(`${nextName}: переключено на ${res.tunnel?.endpoint || 'новый сервер ProtonVPN'}${pingSuffix}`);
			swapOpen = false;
			await Promise.all([onchanged(), ontargetschanged()]);
		} catch (e) {
			applyError = warpErrorMessage(e);
			notifications.error(applyError);
		} finally {
			applying = false;
		}
	}
</script>

<section class="proton-card">
	<div class="proton-toolbar">
		<div class="toolbar-left">
			<h3>ProtonVPN через WARP</h3>
			{#if account}
				<span class="acct-pill">
					<span class="dot ok"></span>
					<span>Free · {onlineServers.length} серв.</span>
				</span>
			{/if}
		</div>
		<div class="toolbar-right">
			<button
				type="button"
				class="guide-toggle"
				aria-expanded={guideOpen}
				onclick={() => (guideOpen = !guideOpen)}
			>
				<HelpCircle size={13} />
				<span>Как это работает</span>
				<span class="chev" class:open={guideOpen}><ChevronDown size={13} /></span>
			</button>
			{#if account}
				<Button
					size="sm"
					variant="secondary"
					loading={pinging}
					disabled={busy || onlineServers.length === 0}
					onclick={pingServers}
					title="Замерить пинг до всех серверов ProtonVPN через выбранный маршрут"
				>
					{#snippet iconBefore()}<Activity size={12} />{/snippet}
					Пинг
				</Button>
				<Button
					size="sm"
					variant="secondary"
					loading={busy}
					disabled={pinging}
					onclick={refreshServers}
					title="Обновить список, нагрузку и пинг серверов"
				>
					{#snippet iconBefore()}<RefreshCcw size={12} />{/snippet}
					Обновить
				</Button>
			{/if}
		</div>
	</div>

	{#if guideOpen}
		<div class="guide-box">
			<p>
				<b>Зачем связка WARP → Proton:</b> внешний WARP-туннель обходит блокировки провайдера (ТСПУ), а внутренний ProtonVPN выводит трафик через выбранную страну (Нидерланды, Япония, США и др.).
			</p>
			<ul>
				<li><b>Аккаунт и ключи:</b> создаются автоматически и бесплатно через сторонний прокси-сервис <span class="mono">warp-api.cfd</span> (сертификат на 1 год, логин и пароль не нужны).</li>
				<li><b>Если уже есть WARP-туннель:</b> при создании Proton он подставится как внешний маршрут автоматически (<span class="mono">MTU 1220</span>, режим <span class="mono">Native WG</span> или <span class="mono">Системный</span>).</li>
				<li><b>Если нужно сменить страну:</b> у всех Proton-туннелей фиксированный внутренний IP <span class="mono">10.2.0.2</span>, поэтому удобнее нажать <b>«Подменить»</b> на существующем Proton-туннеле вместо запуска двух сразу.</li>
			</ul>
		</div>
	{/if}

	{#if proton.accountUnreadable}
		<div class="warn-strip">
			<AlertTriangle size={14} />
			<span>Сохранённые ключи ProtonVPN не удалось расшифровать — переподключите сессию.</span>
		</div>
	{/if}

	{#if !account}
		<div class="empty-wrap">
			<div class="empty-state">
				<div class="empty-icon"><Shield size={20} /></div>
				<div class="empty-body">
					<div class="empty-title">Подключите бесплатный доступ ProtonVPN</div>
					<p class="note">
						Будут сгенерированы ключи WireGuard, 1-летний сертификат и загружен список серверов по странам через <span class="mono">warp-api.cfd</span> (маршрут: <b>{routeSummary}</b> или активный WARP).
					</p>
					<div class="empty-actions">
						<Button variant="primary" size="sm" loading={busy} onclick={connectProton}>
							Подключить ProtonVPN Free
						</Button>
					</div>
				</div>
			</div>
		</div>
	{:else}
		<div class="acct-strip">
			<div class="acct-meta">
				<span class="mono">IP {account.addressV4}</span>
				<span class="sep">·</span>
				<span>DNS <span class="mono">{account.dnsV4}</span></span>
				{#if parseGoTime(account.certExpiration)}
					<span class="sep">·</span>
					<span>сертификат до {formatTime(account.certExpiration)}</span>
				{/if}
				{#if parseGoTime(proton.serversUpdatedAt)}
					<span class="sep">·</span>
					<span>обновлено {formatTime(proton.serversUpdatedAt)}</span>
				{/if}
				{#if parseGoTime(proton.pingAt)}
					<span class="sep">·</span>
					<span>
						пинг {formatTime(proton.pingAt)}{#if proton.pingIface} (<span class="mono">{proton.pingIface}</span>){/if}
					</span>
				{/if}
			</div>
			<div class="acct-actions">
				<Button size="sm" variant="ghost" disabled={busy || pinging} onclick={() => (confirmReissue = true)}>
					Перевыпустить
				</Button>
				<Button
					size="sm"
					variant="ghost"
					disabled={busy || pinging}
					onclick={() => (confirmDelete = true)}
					title="Удалить ключи ProtonVPN"
				>
					{#snippet iconBefore()}<Trash2 size={12} />{/snippet}
					Удалить
				</Button>
			</div>
		</div>

		<div class="filter-strip">
			<div class="country-chips" role="group" aria-label="Фильтр по стране">
				<button
					type="button"
					class="country-chip"
					class:active={countryFilter === 'ALL'}
					onclick={() => (countryFilter = 'ALL')}
				>
					Все ({onlineServers.length})
				</button>
				{#each countries as c (c.code)}
					<button
						type="button"
						class="country-chip"
						class:active={countryFilter === c.code}
						title={c.minPingMs > 0 ? `${countryNameRu(c.code)} · от ${c.minPingMs} мс` : countryNameRu(c.code)}
						onclick={() => (countryFilter = c.code)}
					>
						<span>{countryFlag(c.code)}</span>
						<span class="mono">{c.code}</span>
						<span class="muted">{c.count}</span>
						{#if c.minPingMs > 0}
							<span class="chip-ping mono {latencyTone(c.minPingMs)}">{c.minPingMs} мс</span>
						{/if}
					</button>
				{/each}
			</div>

			<div class="controls-row">
				<label class="search-box">
					<Search size={13} />
					<input
						type="text"
						placeholder="Город, страна или имя сервера…"
						bind:value={searchQuery}
					/>
				</label>

				<label class="port-box">
					<span>Порт</span>
					<select class="select-sm mono" bind:value={selectedPort}>
						{#each ports as pt (pt)}
							<option value={pt}>{pt}</option>
						{/each}
					</select>
				</label>

				<Button
					size="sm"
					variant="primary"
					disabled={filteredServers.length === 0}
					title="Автоматически выберет лучший сервер по пингу и нагрузке"
					onclick={() => openCreate(null)}
				>
					{#snippet iconBefore()}<Zap size={13} />{/snippet}
					Быстро создать лучший
				</Button>
			</div>
		</div>

		<div class="results-area">
			{#if filteredServers.length === 0}
				<div class="empty-state">
					<div class="empty-icon"><Shield size={20} /></div>
					<div class="empty-body">
						<div class="empty-title">Серверы не найдены</div>
						<p class="note">Сбросьте фильтр поиска или нажмите «Обновить» для загрузки списка.</p>
					</div>
				</div>
			{:else}
				<div class="table-wrap">
					<table class="servers">
						<thead>
							<tr>
								<th>Сервер</th>
								<th>Страна</th>
								<th class="r">Пинг</th>
								<th class="r">Нагрузка</th>
								<th class="hide-xs">Endpoint</th>
								<th></th>
							</tr>
						</thead>
						<tbody>
							{#each filteredServers as srv, i (srv.id)}
								{@const tone = protonLoadTone(srv.load)}
								<tr class:top-hit={i === 0}>
									<td>
										<div class="srv-main">
											<span class="mono srv-name">{srv.name}</span>
											{#if srv.city}
												<span class="srv-city">{srv.city}</span>
											{/if}
										</div>
									</td>
									<td>
										<span class="geo">
											<span>{countryFlag(srv.exitCountry)}</span>
											<span class="mono">{srv.exitCountry}</span>
											<span class="muted hide-xs">{countryNameRu(srv.exitCountry)}</span>
										</span>
									</td>
									<td class="r mono">
										{#if srv.pingMs && srv.pingMs > 0}
											{@const pTone = latencyTone(srv.pingMs)}
											<span class="ping-val {pTone}">{srv.pingMs} мс</span>
										{:else}
											<span class="muted">—</span>
										{/if}
									</td>
									<td class="r mono">
										<span class="load-pill {tone}">
											<span class="load-dot"></span>
											{srv.load}%
										</span>
									</td>
									<td class="mono muted hide-xs">{srv.entryIp}:{selectedPort}</td>
									<td class="actions-cell">
										<div class="row-actions">
											{#if anyProtonTarget}
												<Button
													size="sm"
													variant="secondary"
													title="Переключить существующий Proton-туннель на этот сервер"
													onclick={() => openSwap(srv)}
												>
													{#snippet iconBefore()}<Repeat size={12} />{/snippet}
													Подменить
												</Button>
											{/if}
											<Button
												size="sm"
												variant="outline-primary"
												title="Создать новый туннель с этим сервером"
												onclick={() => openCreate(srv)}
											>
												{#snippet iconBefore()}<Plus size={12} />{/snippet}
												{anyProtonTarget ? 'Создать' : 'Туннель'}
											</Button>
											<Button
												size="sm"
												variant="ghost"
												title="Скачать .conf файл"
												loading={exportingId === srv.id}
												onclick={() => exportServerConf(srv)}
											>
												<Download size={12} />
											</Button>
										</div>
									</td>
								</tr>
							{/each}
						</tbody>
					</table>
				</div>
			{/if}
		</div>
	{/if}
</section>

<Modal
	open={createOpen}
	title="Создать туннель ProtonVPN"
	size="md"
	onclose={() => {
		if (!applying) createOpen = false;
	}}
>
	<div class="modal-body">
		{#if applying}
			<div class="apply-progress" role="status" aria-live="polite">
				<strong>Создаю и запускаю туннель ProtonVPN…</strong>
				<p class="note">Импортирую конфигурацию и настраиваю маршрут на роутере.</p>
			</div>
		{/if}
		{#if applyError}<p class="apply-error" role="alert">{applyError}</p>{/if}

		{#if createServer}
			<p class="note">
				Сервер: <span class="mono">{createServer.name}</span> ({countryFlag(createServer.exitCountry)} {createServer.city || createServer.exitCountry}{#if createServer.pingMs && createServer.pingMs > 0} · {createServer.pingMs} мс{/if} · нагрузка {createServer.load}%)
			</p>
		{:else}
			<p class="note">
				Режим: <b>Автовыбор лучшего сервера</b> {createCountry ? `(${countryFlag(createCountry)} ${createCountry})` : '(все страны)'} — будет выбран рабочий сервер с лучшим сочетанием пинга и нагрузки.
			</p>
		{/if}

		{#if hasAddressCollision}
			<div class="warn-box">
				<AlertTriangle size={14} />
				<span>На роутере уже есть туннель с адресом <span class="mono">10.2.0.2</span>. У ProtonVPN этот адрес фиксирован — не запускайте два Proton-туннеля одновременно (для смены страны удобнее использовать «Подменить»).</span>
			</div>
		{/if}

		<label class="stack">
			<span class="label">Название туннеля</span>
			<input class="text" type="text" bind:value={createName} maxlength={64} />
		</label>

		<div class="stack">
			<Dropdown
				label="Маршрут подключения"
				value={createVia}
				options={createViaOptions}
				fullWidth
				onchange={onCreateViaChange}
			/>
			{#if viaLost}
				<p class="note warn">Выбранный внешний WARP-туннель больше недоступен — выберите другой маршрут или прямое подключение.</p>
			{:else if createVia}
				<span class="hint">Каскад WARP → Proton · MTU 1220 · трафик Proton идёт внутри зашифрованного WARP</span>
			{:else if outerWarpTargets.length === 0}
				<span class="hint">Активных внешних WARP-туннелей нет — подключение пойдёт напрямую через провайдера с AWG-маскировкой.</span>
			{/if}
		</div>

		<div class="row-2">
			<div class="stack">
				<span class="label">Тип туннеля</span>
				<SegmentedControl value={createMode} options={modeOptions} ariaLabel="Тип туннеля" onchange={(v) => (createMode = v)} />
			</div>
			<label class="stack">
				<span class="label">Порт Endpoint</span>
				<select class="text mono" bind:value={createPort}>
					{#each ports as pt (pt)}
						<option value={pt}>{pt}</option>
					{/each}
				</select>
			</label>
		</div>

		<div class="stack">
			<span class="label">Протокол</span>
			<SegmentedControl value={createProtocol} options={protocolOptions} ariaLabel="Протокол" onchange={onCreateProtocolChange} />
			{#if createVia && createMode === 'native'}
				<span class="hint">Native WG использует лёгкую AWG-обфускацию ({globalAwg?.jc ?? 4} мусорных пакетов, S1/S2=0, H1–H4=1–4), совместимую с ProtonVPN.</span>
			{/if}
		</div>

		{#if createProtocol === 'awg' && !supportsAsc3 && createMode !== 'kernel'}
			<span class="hint">Для {createMode === 'native' ? 'Native WG' : 'Системного'} на этой прошивке используется ASC 2.0.</span>
		{:else if createProtocol === 'awg' && createMode === 'kernel' && !supportsKernelAwg31 && (globalAwg?.randomTrailers || globalAwg?.disableCookies)}
			<span class="hint">Модуль ядра &lt; 3.1: флаги AWG 3.1 на интерфейсе будут пропущены.</span>
		{/if}

		<label class="stack">
			<span class="label">Макс. пинг, мс (0 = без лимита)</span>
			<input class="text mono" type="number" min={LIMITS.maxRttMs.min} max={LIMITS.maxRttMs.max} step="10" bind:value={createMaxRttMs} />
		</label>

		<div class="stack">
			<label class="check" class:disabled={autopilotLocked}>
				<input type="checkbox" bind:checked={createAutopilot} disabled={autopilotLocked} />
				<span>Сразу включить автопилот (автосмена сервера Proton при падении)</span>
			</label>
			{#if autopilotLocked}
				<span class="hint">Сохраните или отмените несохранённые правки автопилота, чтобы включить его отсюда.</span>
			{/if}
		</div>
	</div>
	{#snippet actions()}
		<Button variant="ghost" onclick={() => (createOpen = false)} disabled={applying}>Отмена</Button>
		<Button variant="primary" loading={applying} disabled={viaLost} onclick={submitCreate}>Создать</Button>
	{/snippet}
</Modal>

<Modal
	open={swapOpen}
	title="Переключить сервер ProtonVPN"
	size="md"
	onclose={() => {
		if (!applying) swapOpen = false;
	}}
>
	<div class="modal-body">
		{#if applying}
			<div class="apply-progress" role="status" aria-live="polite">
				<strong>Переключаю сервер ProtonVPN…</strong>
				<p class="note">Обновляю ключ пира и endpoint на интерфейсе роутера.</p>
			</div>
		{/if}
		{#if applyError}<p class="apply-error" role="alert">{applyError}</p>{/if}

		{#if swapServer}
			<p class="note">
				Новый сервер: <span class="mono">{swapServer.name}</span> ({countryFlag(swapServer.exitCountry)} {swapServer.city || swapServer.exitCountry}{#if swapServer.pingMs && swapServer.pingMs > 0} · {swapServer.pingMs} мс{/if} · {swapServer.entryIp}:{swapPort})
			</p>
		{/if}

		<Dropdown
			label="Целевой Proton-туннель"
			value={swapTarget}
			options={swapOptions}
			fullWidth
			onchange={(v) => {
				swapTarget = v;
				const tgt = targets.find((x) => targetKey(x.mode, x.id) === v);
				if (tgt?.mode === 'native' && swapProtocol === 'wg') swapProtocol = 'awg';
			}}
		/>

		{#if !anyProtonTarget}
			<p class="note warn">Сначала создайте хотя бы один ProtonVPN-туннель.</p>
		{:else if swapTargetLost}
			<p class="note warn">Выбранный Proton-туннель больше недоступен для подмены — выберите другой.</p>
		{:else if swapProtoIncompatible}
			<p class="note warn">Native WG требует протокол AmneziaWG.</p>
		{/if}

		<div class="row-2">
			<label class="stack">
				<span class="label">Порт Endpoint</span>
				<select class="text mono" bind:value={swapPort}>
					{#each ports as pt (pt)}
						<option value={pt}>{pt}</option>
					{/each}
				</select>
			</label>
			<div class="stack">
				<span class="label">Протокол</span>
				<SegmentedControl value={swapProtocol} options={swapProtocolOptions} ariaLabel="Протокол" onchange={(v) => (swapProtocol = v)} />
			</div>
		</div>

		<div class="stack">
			<label class="check" class:disabled={autopilotLocked}>
				<input type="checkbox" bind:checked={swapAutopilot} disabled={autopilotLocked} />
				<span>Включить автопилот для этого туннеля</span>
			</label>
			{#if autopilotLocked}
				<span class="hint">Сохраните или отмените несохранённые правки автопилота, чтобы включить его отсюда.</span>
			{/if}
		</div>
	</div>
	{#snippet actions()}
		<Button variant="ghost" onclick={() => (swapOpen = false)} disabled={applying}>Отмена</Button>
		<Button variant="primary" loading={applying} disabled={!swapTargetSelectable || !anyProtonTarget || swapProtoIncompatible} onclick={submitSwap}>Подменить</Button>
	{/snippet}
</Modal>

<ConfirmModal
	open={confirmReissue}
	title="Перевыпустить ключи ProtonVPN?"
	message="Будет сгенерирована новая пара ключей и сертификат через warp-api.cfd."
	secondary="Существующие Proton-туннели со старым ключом могут перестать подключаться."
	confirmLabel="Перевыпустить"
	variant="danger"
	{busy}
	onConfirm={reissueProton}
	onClose={() => (confirmReissue = false)}
/>

<ConfirmModal
	open={confirmDelete}
	title="Удалить учётную запись ProtonVPN?"
	message="Ключи и кэш серверов ProtonVPN будут удалены с роутера."
	secondary="Уже созданные туннели останутся в списке туннелей."
	confirmLabel="Удалить"
	variant="danger"
	{busy}
	onConfirm={deleteProton}
	onClose={() => (confirmDelete = false)}
/>

<style>
	.proton-card {
		border: 1px solid var(--color-border);
		border-radius: var(--radius);
		background: var(--color-bg-secondary);
		overflow: hidden;
		display: flex;
		flex-direction: column;
	}
	.proton-toolbar {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 0.5rem 0.75rem;
		padding: 0.6rem 0.85rem;
		border-bottom: 1px solid var(--color-border);
		flex-wrap: wrap;
	}
	.toolbar-left {
		display: flex;
		align-items: center;
		gap: 0.55rem;
		flex-wrap: wrap;
	}
	.toolbar-left h3 {
		margin: 0;
		font-size: 0.92rem;
		font-weight: 600;
		color: var(--color-text-primary);
	}
	.toolbar-right {
		display: flex;
		align-items: center;
		gap: 0.45rem;
		margin-left: auto;
	}
	.acct-pill {
		display: inline-flex;
		align-items: center;
		gap: 0.35rem;
		padding: 0.14rem 0.5rem;
		border-radius: 999px;
		font-size: 0.72rem;
		background: var(--color-bg-tertiary);
		border: 1px solid var(--color-border);
		color: var(--color-text-secondary);
	}
	.dot {
		width: 7px;
		height: 7px;
		border-radius: 50%;
		background: var(--color-text-muted);
	}
	.dot.ok {
		background: var(--color-success);
	}
	.guide-toggle {
		display: inline-flex;
		align-items: center;
		gap: 0.3rem;
		height: 28px;
		padding: 0 0.55rem;
		border: 1px solid var(--color-border);
		border-radius: var(--radius-sm);
		background: transparent;
		color: var(--color-text-secondary);
		font: inherit;
		font-size: 0.75rem;
		cursor: pointer;
	}
	.guide-toggle:hover {
		background: var(--color-bg-hover);
		color: var(--color-text-primary);
	}
	.chev {
		display: inline-flex;
		transition: transform 0.15s ease;
	}
	.chev.open {
		transform: rotate(180deg);
	}
	.guide-box {
		padding: 0.65rem 0.85rem;
		background: color-mix(in srgb, var(--color-accent-tint) 35%, var(--color-bg-primary));
		border-bottom: 1px solid var(--color-border);
		font-size: 0.76rem;
		line-height: 1.42;
		color: var(--color-text-secondary);
	}
	.guide-box p {
		margin: 0 0 0.35rem;
	}
	.guide-box ul {
		margin: 0;
		padding-left: 1.15rem;
		display: flex;
		flex-direction: column;
		gap: 0.22rem;
	}
	.warn-strip {
		display: flex;
		align-items: center;
		gap: 0.45rem;
		padding: 0.5rem 0.85rem;
		font-size: 0.76rem;
		color: var(--color-warning);
		background: var(--color-warning-tint, rgba(234, 179, 8, 0.1));
		border-bottom: 1px solid var(--color-border);
	}
	.acct-strip {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 0.5rem;
		padding: 0.42rem 0.85rem;
		border-bottom: 1px solid var(--color-border);
		background: var(--color-bg-primary);
		flex-wrap: wrap;
	}
	.acct-meta {
		display: flex;
		align-items: center;
		flex-wrap: wrap;
		gap: 0.3rem;
		font-size: 0.73rem;
		color: var(--color-text-secondary);
	}
	.sep {
		color: var(--color-text-muted);
	}
	.acct-actions {
		display: flex;
		align-items: center;
		gap: 0.25rem;
		margin-left: auto;
	}
	.empty-wrap,
	.results-area {
		padding: 0.65rem 0.85rem;
	}
	.empty-state {
		display: flex;
		align-items: center;
		gap: 0.75rem;
		padding: 0.85rem 0.9rem;
		border: 1px dashed var(--color-border);
		border-radius: var(--radius-sm);
		background: color-mix(in srgb, var(--color-bg-primary) 65%, transparent);
	}
	.empty-icon {
		width: 2.25rem;
		height: 2.25rem;
		border-radius: 999px;
		display: inline-flex;
		align-items: center;
		justify-content: center;
		background: var(--color-accent-tint);
		color: var(--color-accent);
		flex-shrink: 0;
	}
	.empty-body {
		display: flex;
		flex-direction: column;
		gap: 0.3rem;
		min-width: 0;
	}
	.empty-title {
		font-size: 0.82rem;
		font-weight: 600;
		color: var(--color-text-primary);
	}
	.empty-actions {
		margin-top: 0.25rem;
	}
	.filter-strip {
		display: flex;
		flex-direction: column;
		gap: 0.55rem;
		padding: 0.6rem 0.85rem;
		background: color-mix(in srgb, var(--color-bg-tertiary) 45%, transparent);
		border-bottom: 1px solid var(--color-border);
	}
	.country-chips {
		display: flex;
		flex-wrap: wrap;
		gap: 0.32rem;
	}
	.country-chip {
		display: inline-flex;
		align-items: center;
		gap: 0.28rem;
		padding: 0.2rem 0.52rem;
		border-radius: 999px;
		border: 1px solid var(--color-border);
		background: var(--color-bg-secondary);
		color: var(--color-text-secondary);
		font: inherit;
		font-size: 0.73rem;
		cursor: pointer;
	}
	.country-chip:hover {
		border-color: var(--color-border-hover);
		color: var(--color-text-primary);
	}
	.country-chip.active {
		background: var(--color-accent-tint);
		border-color: var(--color-accent-border);
		color: var(--color-accent);
		font-weight: 600;
	}
	.controls-row {
		display: flex;
		align-items: center;
		gap: 0.5rem;
		flex-wrap: wrap;
	}
	.search-box {
		flex: 1 1 12rem;
		display: inline-flex;
		align-items: center;
		gap: 0.4rem;
		height: 30px;
		padding: 0 0.55rem;
		border: 1px solid var(--color-border);
		border-radius: var(--radius-sm);
		background: var(--color-bg-secondary);
		color: var(--color-text-muted);
	}
	.search-box input {
		width: 100%;
		border: 0;
		outline: none;
		background: transparent;
		color: var(--color-text-primary);
		font: inherit;
		font-size: 0.78rem;
	}
	.port-box {
		display: inline-flex;
		align-items: center;
		gap: 0.35rem;
		font-size: 0.74rem;
		color: var(--color-text-secondary);
	}
	.select-sm {
		height: 30px;
		padding: 0 0.45rem;
		border: 1px solid var(--color-border);
		border-radius: var(--radius-sm);
		background: var(--color-bg-secondary);
		color: var(--color-text-primary);
		font-size: 0.78rem;
	}
	.table-wrap {
		max-height: 22rem;
		overflow: auto;
		border: 1px solid var(--color-border);
		border-radius: var(--radius-sm);
	}
	.servers {
		width: 100%;
		border-collapse: collapse;
		font-size: 0.78rem;
	}
	.servers th {
		position: sticky;
		top: 0;
		z-index: 1;
		text-align: left;
		font-weight: 500;
		font-size: 0.7rem;
		color: var(--color-text-muted);
		padding: 0.38rem 0.55rem;
		background: var(--color-bg-secondary);
		border-bottom: 1px solid var(--color-border);
		white-space: nowrap;
	}
	.servers td {
		padding: 0.34rem 0.55rem;
		border-bottom: 1px solid var(--color-border);
		color: var(--color-text-primary);
		white-space: nowrap;
		vertical-align: middle;
	}
	.servers tr:last-child td {
		border-bottom: 0;
	}
	.servers tr.top-hit td {
		background: color-mix(in srgb, var(--color-accent-tint) 38%, transparent);
	}
	.servers tr:hover td {
		background: var(--color-bg-hover);
	}
	.srv-main {
		display: flex;
		flex-direction: column;
		gap: 0.05rem;
	}
	.srv-name {
		font-weight: 600;
	}
	.srv-city {
		font-size: 0.7rem;
		color: var(--color-text-muted);
	}
	.geo {
		display: inline-flex;
		align-items: center;
		gap: 0.3rem;
	}
	.load-pill {
		display: inline-flex;
		align-items: center;
		gap: 0.3rem;
		font-weight: 600;
	}
	.load-dot {
		width: 6px;
		height: 6px;
		border-radius: 50%;
		background: var(--color-text-muted);
	}
	.load-pill.ok {
		color: var(--latency-color-ok, var(--color-success));
	}
	.load-pill.ok .load-dot {
		background: var(--latency-color-ok, var(--color-success));
	}
	.load-pill.slow {
		color: var(--latency-color-slow, var(--color-warning));
	}
	.load-pill.slow .load-dot {
		background: var(--latency-color-slow, var(--color-warning));
	}
	.load-pill.fail {
		color: var(--latency-color-fail, var(--color-error));
	}
	.load-pill.fail .load-dot {
		background: var(--latency-color-fail, var(--color-error));
	}
	.ping-val {
		font-weight: 600;
	}
	.chip-ping {
		font-size: 0.68rem;
		font-weight: 600;
	}
	.ping-val.ok,
	.chip-ping.ok {
		color: var(--latency-color-ok, var(--color-success));
	}
	.ping-val.slow,
	.chip-ping.slow {
		color: var(--latency-color-slow, var(--color-warning));
	}
	.ping-val.fail,
	.chip-ping.fail {
		color: var(--latency-color-fail, var(--color-error));
	}
	.r {
		text-align: right !important;
	}
	.actions-cell {
		width: 1%;
	}
	.row-actions {
		display: inline-flex;
		align-items: center;
		gap: 0.25rem;
		justify-content: flex-end;
	}
	.modal-body {
		display: flex;
		flex-direction: column;
		gap: 0.75rem;
	}
	.stack {
		display: flex;
		flex-direction: column;
		gap: 0.25rem;
	}
	.row-2 {
		display: grid;
		grid-template-columns: repeat(2, minmax(0, 1fr));
		gap: 0.65rem;
		align-items: end;
	}
	.check.disabled {
		opacity: 0.6;
		cursor: not-allowed;
	}
	.label {
		font-size: 0.74rem;
		font-weight: 500;
		color: var(--color-text-secondary);
	}
	.text {
		width: 100%;
		height: 34px;
		box-sizing: border-box;
		padding: 0.25rem 0.5rem;
		font-size: 0.8125rem;
		background: var(--color-bg-tertiary);
		border: 1px solid var(--color-border);
		border-radius: var(--radius-sm);
		color: var(--color-text-primary);
	}
	.hint,
	.note {
		margin: 0;
		font-size: 0.74rem;
		line-height: 1.38;
		color: var(--color-text-muted);
	}
	.note.warn {
		color: var(--color-warning);
	}
	.warn-box {
		display: flex;
		align-items: flex-start;
		gap: 0.45rem;
		padding: 0.5rem 0.65rem;
		border: 1px solid var(--color-warning-border, var(--color-border));
		border-radius: var(--radius-sm);
		background: var(--color-warning-tint, rgba(234, 179, 8, 0.1));
		color: var(--color-warning);
		font-size: 0.74rem;
		line-height: 1.38;
	}
	.warn-box :global(svg) {
		flex-shrink: 0;
		margin-top: 0.1rem;
	}
	.check {
		display: inline-flex;
		align-items: center;
		gap: 0.45rem;
		font-size: 0.78rem;
		color: var(--color-text-secondary);
		cursor: pointer;
	}
	.apply-progress {
		padding: 0.55rem 0.7rem;
		border: 1px solid var(--color-accent-border);
		border-radius: var(--radius-sm);
		background: var(--color-accent-tint);
		display: flex;
		flex-direction: column;
		gap: 0.2rem;
	}
	.apply-error {
		margin: 0;
		padding: 0.45rem 0.6rem;
		border-radius: var(--radius-sm);
		background: var(--color-error-tint);
		color: var(--color-error);
		font-size: 0.76rem;
	}
	.mono {
		font-family: var(--font-mono);
	}
	.muted {
		color: var(--color-text-muted);
	}
	@media (max-width: 640px) {
		.hide-xs {
			display: none;
		}
		.row-2 {
			grid-template-columns: 1fr;
		}
	}
</style>
