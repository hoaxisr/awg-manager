<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import { m, uiText, type UiText } from '$lib/i18n';
	import { api } from '$lib/api/client';
	import { servers } from '$lib/stores/servers';
	import { notifications } from '$lib/stores/notifications';
	import { SaveError } from '$lib/components/layout';
	import {
		Button,
		ChipMultiSelect,
		Dropdown,
		EditorShell,
		FieldHint,
		Input,
		RadioGroup,
		Toggle,
		type DropdownOption,
	} from '$lib/components/ui';
	import { isStandardAccessPolicyName } from '$lib/utils/accessPolicy';
	import {
		emptyEndpointDescription,
		emptyEndpointPlaceholder,
		isValidEndpointHost,
		directKeenDns,
		resolveClientEndpointHost,
	} from '$lib/utils/endpoint';
	import { formatSubnetPlaceholder, type NatMode } from '$lib/utils/network';
	import {
		afterCreate,
		changedGroups,
		managedDraft,
		managedIngressRef,
		newServerDraft,
		saveManagedServer,
		saveSystemServer,
		systemDraft,
		systemIngressOn,
		systemIngressRef,
		withApplied,
		type WgServerDraft,
	} from './wgServerSave';
	import PortField from '../PortField.svelte';
	import { isValidPort } from '../portValidation';

	interface Props {
		kind: 'managed' | 'system';
		/** null — создание нового managed-сервера. */
		serverId: string | null;
		/** ingressInterfaces sing-box (IngressData.singboxIngress). */
		ingressRefs: string[];
		/** ingressRefs прочитаны; до этого переключатель sing-box закрыт. */
		ingressLoaded: boolean;
		engine: 'sing-box' | 'firc';
		lanSegmentOptions: { value: string; label: string }[];
		wanIP: string;
		/** Запрос WAN IP страницы не удался. */
		wanFailed: boolean;
		/** LAN-адрес роутера — в пояснении к режимам NAT. */
		routerIP: string;
		/** Порты всех серверов — для подсказки свободного при создании. */
		existingListenPorts: number[];
		supportsAwg31: boolean;
		/** Запись ingressInterfaces под замком настроек sing-box. */
		setIngress: (ref: string, enabled: boolean) => Promise<void>;
		onclose: () => void;
	}

	let {
		kind,
		serverId,
		ingressRefs,
		ingressLoaded,
		engine,
		lanSegmentOptions,
		wanIP,
		wanFailed,
		routerIP,
		existingListenPorts,
		supportsAwg31,
		setIngress,
		onclose,
	}: Props = $props();

	const DEFAULT_LISTEN_PORT = 51820;
	const MAX_LISTEN_PORT = 65535;

	function suggestListenPort(occupied: number[]): number {
		const used = new Set(occupied.filter((p) => Number.isInteger(p) && p > 0 && p <= MAX_LISTEN_PORT));
		for (let port = DEFAULT_LISTEN_PORT; port <= MAX_LISTEN_PORT; port++) {
			if (!used.has(port)) return port;
		}
		return DEFAULT_LISTEN_PORT;
	}

	// После создания окно становится правкой созданного сервера.
	let id = $state(untrack(() => serverId));
	const creating = $derived(kind === 'managed' && id === null);

	const managedLive = $derived(
		kind === 'managed' && id ? ($servers.data?.managed.find((s) => s.interfaceName === id) ?? null) : null,
	);
	const systemLive = $derived(
		kind === 'system' && id ? ($servers.data?.servers.find((s) => s.id === id) ?? null) : null,
	);
	// Сервер без своего адреса отдаёт клиентам имя KeenDNS. Оно одно на роутер, поэтому
	// новому серверу подходит имя из записи любого другого. Серверов ещё нет — имя
	// неизвестно, и поле ничего не подсказывает: WAN IP мог бы оказаться неправдой.
	const keenDnsFrom = $derived(
		managedLive ?? systemLive ?? $servers.data?.managed[0] ?? $servers.data?.servers[0] ?? null,
	);
	const keenDns = $derived(directKeenDns(keenDnsFrom));
	const liveDraft = $derived(
		managedLive
			? managedDraft(managedLive, ingressRefs.includes(managedIngressRef(managedLive.interfaceName)))
			: systemLive
				? systemDraft(systemLive, systemIngressOn(ingressRefs, systemLive))
				: null,
	);

	// Сохранённое на момент открытия, после частичного сбоя — плюс применённые
	// группы. Оно решает, что «изменено» и что отправлять. Живые данные — только
	// для показа: сравнение с ними отправило бы нетронутую группу со значением
	// из черновика, т. е. откатило бы чужую правку или прочитанное позже.
	let baseline = $state<WgServerDraft | null>(untrack(() => liveDraft));

	const initial = untrack(() => baseline ?? newServerDraft(suggestListenPort(existingListenPorts)));
	let draft = $state<WgServerDraft>({ ...initial, lanSegments: [...initial.lanSegments] });
	// Образец «без правок» для окна создания; подсказки адреса и WAN двигают и его.
	let createDefaults = $state<WgServerDraft>(initial);

	const dirty = $derived(
		baseline
			? changedGroups(draft, baseline).length > 0
			: changedGroups(draft, createDefaults).length > 0 ||
					draft.generateAsc !== createDefaults.generateAsc ||
					draft.awg31,
	);

	let busy = $state(false);
	let saveError = $state.raw<{ error: unknown; title?: string; note?: string } | null>(null);
	let endpointError = $state<UiText>('');
	let policies = $state<{ id: string; description: string }[]>([]);
	// «Отсутствует» — только по прочитанному списку: пока его нет (или чтение
	// упало), выбранная политика показывается как есть.
	let policiesLoaded = $state(false);

	const natKnown = $derived(kind === 'managed' || (systemLive?.natModeKnown ?? true));
	const policyKnown = $derived(kind === 'managed' || (systemLive?.policyKnown ?? true));

	// Поля, закрытые до чтения (NAT и политика системного, sing-box до загрузки
	// настроек), пользователь тронуть не мог: прочитанное значение становится
	// и черновиком, и сохранённым — иначе в черновике осталась бы заглушка.
	let natWasKnown = $state(untrack(() => natKnown));
	let policyWasKnown = $state(untrack(() => policyKnown));
	let ingressWasLoaded = $state(untrack(() => ingressLoaded));
	$effect(() => {
		const live = liveDraft;
		if (!ingressWasLoaded && ingressLoaded) {
			// Нового сервера в ingressInterfaces нет: «выкл» — настоящее значение,
			// синхронизировать нечего, и выбор пользователя переживёт create.
			if (!baseline) ingressWasLoaded = true;
			else if (live) {
				draft.ingress = baseline.ingress = live.ingress;
				ingressWasLoaded = true;
			}
		}
		if (!live || !baseline) return;
		if (!natWasKnown && natKnown) {
			draft.natMode = baseline.natMode = live.natMode;
			natWasKnown = true;
		}
		if (!policyWasKnown && policyKnown) {
			draft.policy = baseline.policy = live.policy;
			policyWasKnown = true;
		}
	});
	// Поле открыто только после синхронизации: несинхронизированное не правится.
	const natOpen = $derived(natKnown && natWasKnown);
	const policyOpen = $derived(policyKnown && policyWasKnown);
	const ingressOpen = $derived(ingressLoaded && ingressWasLoaded);

	// Новый сервер: endpoint заполняется WAN IP, когда тот пришёл, если поле не трогали.
	$effect(() => {
		const ip = wanIP;
		untrack(() => {
			if (!creating || !ip || draft.endpoint !== createDefaults.endpoint) return;
			draft.endpoint = ip;
			createDefaults = { ...createDefaults, endpoint: ip };
		});
	});

	onMount(() => {
		void api
			.getManagedServerPolicies()
			.then((p) => {
				policies = p;
				policiesLoaded = true;
			})
			.catch(() => (policies = []));
		if (!creating) return;
		void api
			.suggestManagedServerAddress()
			.then((s) => {
				// Подсказка не перетирает уже введённое.
				if (draft.address === createDefaults.address) draft.address = s.address;
				if (draft.mask === createDefaults.mask) draft.mask = s.mask;
				createDefaults = { ...createDefaults, address: s.address, mask: s.mask };
			})
			.catch(() => {});
	});

	const natOptions = $derived<{ value: NatMode; label: string }[]>([
		{ value: 'full', label: m.servers_wg_nat_full() },
		{ value: 'internet-only', label: m.servers_wg_nat_internet() },
		{ value: 'none', label: m.servers_wg_nat_none() },
	]);

	// Политика, которой больше нет на роутере, остаётся видимой — иначе поле
	// молча показало бы «по умолчанию».
	// Выбранная в черновике и сохранённая на роутере — обе в списке, даже если
	// сменились под открытым окном: иначе поле показало бы пустоту.
	const policyOptions = $derived.by<DropdownOption[]>(() => {
		const known = policies
			.filter((o) => isStandardAccessPolicyName(o.id))
			.map((o) => ({ value: o.id, label: o.description ? `${o.id} — ${o.description}` : o.id }));
		const orphans = [...new Set([draft.policy, liveDraft?.policy ?? 'none'])].filter(
			(p) => p !== 'none' && p !== 'permit' && p !== 'deny' && !known.some((o) => o.value === p),
		);
		return [
			{ value: 'none', label: m.servers_policy_default() },
			...orphans.map((p) => ({ value: p, label: policiesLoaded ? m.servers_policy_missing({ policy: p }) : p })),
			...known,
		];
	});

	const title = $derived(
		creating
			? m.servers_wg_editor_create_title()
			: m.servers_wg_editor_title({
					name: managedLive?.description || systemLive?.description || id || '',
				}),
	);
	const natOn = $derived(draft.natMode !== 'none');

	// Имя интерфейса ядра системного сервера — с момента открытия. id (имя NDMS)
	// в ingressInterfaces писать нельзя: такую запись бэкенд не маршрутизирует.
	const systemIface = untrack(() => systemLive?.interfaceName ?? null);

	function ingressRef(sid: string): string {
		if (kind === 'managed') return managedIngressRef(sid);
		if (!systemIface) throw new Error(m.servers_wg_server_gone());
		return systemIngressRef(systemIface);
	}

	const subnet = $derived(formatSubnetPlaceholder(draft.address, draft.mask));
	const natHelp = $derived(
		[
			m.servers_wg_nat_help_full({ wan: wanIP ? ` (${wanIP})` : '', router: routerIP ? ` (${routerIP})` : '' }),
			m.servers_wg_nat_help_internet({ wan: wanIP ? ` (${wanIP})` : '', subnet }),
			m.servers_wg_nat_help_none({ subnet }),
		].join(' '),
	);
	const endpointUnknown = $derived(wanFailed && !resolveClientEndpointHost(draft.endpoint, keenDns, ''));

	// Диапазон поля MTU; бэкенд границ не проверяет (0 = по умолчанию), поэтому здесь.
	const MTU_MIN = 1280;
	const MTU_MAX = 1500;
	// Проверяется только своя правка: значение из записи вне диапазона (бэкап,
	// прежние версии) не мешает сохранить другие поля.
	const mtuError = $derived(
		kind === 'managed' &&
			draft.mtu !== baseline?.mtu &&
			!(Number.isInteger(draft.mtu) && draft.mtu >= MTU_MIN && draft.mtu <= MTU_MAX)
			? m.servers_edit_mtu_range({ min: MTU_MIN, max: MTU_MAX })
			: '',
	);

	async function save(): Promise<void> {
		saveError = null;
		// Негодное значение прежних версий не мешает править остальное.
		endpointError =
			draft.endpoint.trim() === baseline?.endpoint.trim() || isValidEndpointHost(draft.endpoint)
				? ''
				: () => m.servers_edit_endpoint_invalid();
		// Негодный порт — поле уже показывает ошибку, запроса нет.
		if (endpointError || mtuError || busy || !isValidPort(draft.listenPort)) return;
		busy = true;
		const current = $state.snapshot(draft) as WgServerDraft;
		const base = baseline;
		const common = {
			apply: (s: Parameters<typeof servers.applyMutationResponse>[0]) => servers.applyMutationResponse(s),
			setIngress: (sid: string, on: boolean) => setIngress(ingressRef(sid), on),
		};
		try {
			const res =
				kind === 'managed'
					? await saveManagedServer(current, base, {
							...common,
							id,
							supportsAwg31,
							api,
							live: liveDraft,
						})
					: await saveSystemServer(current, base as WgServerDraft, {
							...common,
							id: id as string,
							natKnown: natOpen,
							policyKnown: policyOpen,
							api,
						});
			// Без id сервера в списке нет — о нём скажет «Не сохранено», а не «создан».
			if (res.unverified && res.id) notifications.warning(m.servers_wg_asc_unverified(), { details: res.unverified instanceof Error ? res.unverified.message : undefined });
			if (res.ok) {
				notifications.success(creating ? m.servers_page_created() : m.servers_wg_saved());
				onclose();
				return;
			}
			if (res.id) {
				baseline = withApplied(base ?? afterCreate(current), current, res.applied);
				id = res.id;
			}
			// Ничего не применилось — не говорить «уже применённое осталось в силе».
			const partial = res.applied.length > 0;
			saveError = {
				error: res.error,
				title: partial ? m.servers_wg_save_partial() : undefined,
				note: [res.held && `${res.held[0].toUpperCase()}${res.held.slice(1)}.`, partial && m.servers_wg_save_partial_note()].filter(Boolean).join(' '),
			};
			// Перечитать: разделы покажут то, что реально на роутере.
			servers.invalidate();
		} finally {
			busy = false;
		}
	}
</script>

<EditorShell {title} description={m.servers_wg_editor_desc()} {dirty} locked={busy} {onclose} aside={egress}>
	<h3 class="editor-group-title">{m.servers_wg_group_basic()}</h3>
	{#if kind === 'managed'}
		<Input
			label={m.servers_edit_label_name()}
			id="wg-srv-name"
			placeholder="AWGM WG Server"
			maxlength={64}
			fullWidth
			bind:value={draft.description}
		/>
		<div class="wg-grid">
			<Input label={m.servers_edit_label_ip()} id="wg-srv-address" placeholder="10.10.0.1" spellcheck={false} fullWidth bind:value={draft.address} />
			<Input label={m.servers_edit_label_mask()} id="wg-srv-mask" placeholder="24" fullWidth bind:value={draft.mask} />
		</div>
		<div class="wg-grid">
			<PortField label={m.tunnels_card_port()} id="wg-srv-port" bind:value={draft.listenPort} />
			<Input
				label="MTU"
				id="wg-srv-mtu"
				type="number"
				min={String(MTU_MIN)}
				max={String(MTU_MAX)}
				help={m.servers_edit_mtu_hint()}
				error={mtuError}
				fullWidth
				value={String(draft.mtu)}
				oninput={(v) => (draft.mtu = Number(v))}
			/>
		</div>
	{/if}
	<Input
		label={m.servers_wg_row_endpoint()}
		id="wg-srv-endpoint"
		help={kind === 'managed' ? m.servers_edit_endpoint_hint() : emptyEndpointDescription(keenDns)}
		placeholder={keenDnsFrom ? emptyEndpointPlaceholder(keenDns, wanIP) : ''}
		spellcheck={false}
		autocomplete="off"
		error={uiText(endpointError)}
		fullWidth
		bind:value={draft.endpoint}
	/>
	{#if endpointUnknown}
		<p class="field-callout-warn">{m.servers_wg_wan_failed()}</p>
	{/if}
	{#if creating}
		<Toggle
			label={m.servers_create_gen_asc()}
			spinner="none"
			help={m.servers_create_asc_hint()}
			checked={draft.generateAsc}
			onchange={(v) => (draft.generateAsc = v)}
			size="sm"
		/>
		{#if draft.generateAsc}
			<Toggle
				label={m.servers_create_awg31()}
				spinner="none"
				hint={supportsAwg31 ? m.servers_create_awg31_hint() : m.servers_create_awg31_unsupported()}
				checked={draft.awg31}
				disabled={!supportsAwg31}
				onchange={(v) => (draft.awg31 = v)}
				size="sm"
			/>
		{/if}
	{/if}
	<SaveError error={saveError?.error} title={saveError?.title} note={saveError?.note} />

	{#snippet actions(cancel)}
		<Button variant="primary" onclick={save} loading={busy} disabled={!draft.address || !draft.mask}>
			{m.common_save()}
		</Button>
		<Button variant="ghost" disabled={busy} onclick={cancel}>{m.common_cancel()}</Button>
	{/snippet}
</EditorShell>

{#snippet egress()}
	<h3 class="editor-group-title">{m.servers_wg_group_egress()}</h3>
	{#if kind === 'managed'}
		<RadioGroup
			label={m.servers_wg_nat_mode()}
			help={natHelp}
			name="wg-srv-nat-{id ?? 'new'}"
			value={draft.natMode}
			options={natOptions}
			onchange={(v) => (draft.natMode = v)}
		/>
		<div class="wg-chips">
			<span class="wg-chips-label">
				{m.servers_managed_lan_title()}
				<FieldHint text={m.servers_managed_lan_desc()} ariaLabel={m.ui_field_help_aria({ label: m.servers_managed_lan_title() })} />
			</span>
			<ChipMultiSelect
				values={draft.lanSegments}
				options={lanSegmentOptions}
				onchange={(next) => (draft.lanSegments = next)}
			/>
		</div>
		{#if managedLive?.foreignAcls?.length}
			<p class="field-callout-warn">{m.servers_managed_foreign_acls({ acls: managedLive.foreignAcls.join(', ') })}</p>
		{/if}
		{#if draft.ingress && draft.natMode === 'full'}
			<p class="field-callout-warn">{m.servers_managed_nat_ingress_warning()}</p>
		{/if}
	{:else}
		<Toggle
			label={m.servers_wg_nat_label()}
			spinner="none"
			help={natOn ? m.servers_card_nat_on_desc() : m.servers_card_nat_off_desc()}
			checked={natOn}
			disabled={!natOpen}
			onchange={(v) => (draft.natMode = v ? 'full' : 'none')}
		/>
		{#if !natKnown}
			<p class="field-callout-warn">{m.servers_card_nat_unreadable()}</p>
		{:else if draft.ingress && natOn}
			<p class="field-callout-warn">{m.servers_card_nat_ingress_warning()}</p>
		{/if}
	{/if}
	<Dropdown
		label={m.servers_policy_title()}
		help={m.servers_policy_desc()}
		value={draft.policy}
		options={policyOptions}
		disabled={!policyOpen}
		fullWidth
		onchange={(v) => (draft.policy = v)}
	/>
	{#if !policyKnown}
		<p class="field-callout-warn">{m.servers_card_policy_unreadable()}</p>
	{/if}
	{#if engine === 'firc'}
		<!-- Пакет firc маршрутизирует клиентов сервера по своему «app.link», не панель. -->
		<p class="kv-muted">{m.servers_card_ingress_firc_hint()}</p>
	{:else}
		<Toggle
			label={m.servers_wg_ingress_label()}
			spinner="none"
			help={m.servers_card_ingress_desc()}
			hint={ingressOpen ? '' : m.servers_wg_ingress_unread()}
			checked={draft.ingress}
			disabled={!ingressOpen}
			onchange={(v) => (draft.ingress = v)}
		/>
	{/if}
{/snippet}

<style>
	.wg-grid {
		display: grid;
		grid-template-columns: repeat(2, minmax(0, 1fr));
		gap: 12px;
	}
	@media (max-width: 760px) {
		.wg-grid {
			grid-template-columns: minmax(0, 1fr);
		}
	}
	.wg-chips {
		display: flex;
		flex-direction: column;
		gap: 6px;
	}
	.wg-chips-label {
		display: inline-flex;
		align-items: center;
		gap: 4px;
		font-size: 13px;
		color: var(--color-text-muted);
	}
</style>
