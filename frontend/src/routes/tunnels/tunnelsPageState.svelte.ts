// Состояние и обработчики страницы «Туннели». Данные сторов страница отдаёт
// геттерами (sources), здесь — то, чем владеет страница: диалоги, флаги
// загрузки, импорт/экспорт, удаление. Объект целиком подходит и как контекст
// модалок, и как обработчики разделов.
import { goto } from '$app/navigation';
import { api } from '$lib/api/client';
import { m } from '$lib/i18n';
import { isMockDevMode } from '$lib/env';
import { tunnels } from '$lib/stores/legacyTunnels';
import { notifications } from '$lib/stores/notifications';
import { getCurrentTrafficRate, loadHistory, subscribeTraffic } from '$lib/stores/traffic';
import { awgTunnelTableSort, type AwgTunnelSortKey } from '$lib/stores/tunnelTableSort';
import { externalActive, isManagedTunnelOn } from '$lib/components/tunnels/tunnelPageSelectors';
import type { TunnelPageModalsContext } from '$lib/components/tunnels/tunnelPageModalsContext';
import type {
	AwgRowView,
	AwgSectionHandlers,
	EndpointScope,
	ExternalRowHandlers,
	SystemSectionHandlers,
} from '$lib/components/tunnels/sections/awgRows';
import type { SubscriptionActiveCardVM } from '$lib/components/subscriptions/subscriptionVMs';
import type {
	ExternalTunnel,
	SingboxTunnel,
	Subscription,
	SystemInfo,
	SystemTunnel,
	TunnelListItem,
	TunnelReferencedError,
} from '$lib/types';
import { autoBackend } from '$lib/utils/backendAvailability';
import { resolveSubscriptionMemberTag } from '$lib/utils/subscriptionMember';
import { liveActiveIds, watchLiveActives } from '$lib/utils/subscriptionLiveActives';
import { failure, notifyFailure } from '$lib/utils/failure';
import { checkTunnelLink, importAndEnable, removeTunnel, toggleTunnel } from '$lib/utils/tunnelActions';
import type { Connectivity } from '$lib/utils/legacyTunnelState';

type WizardPreselect = 'choose' | 'single' | 'inline' | 'url';

export interface TunnelsPageSources {
	awgList(): TunnelListItem[];
	systemList(): SystemTunnel[];
	externalList(): ExternalTunnel[];
	singboxTunnelsList(): SingboxTunnel[];
	subscriptionsList(): Subscription[];
	connectivity(): Map<string, Connectivity>;
	sysInfo(): SystemInfo | null;
}

export class TunnelsPageState
	implements TunnelPageModalsContext, AwgSectionHandlers, SystemSectionHandlers, ExternalRowHandlers
{
	#src: TunnelsPageSources;

	toggleLoading = $state<Record<string, boolean>>({});
	pingChecking = $state<Record<string, boolean>>({});
	deleteLoading = $state<Record<string, boolean>>({});
	deleteConfirmId = $state<string | null>(null);
	unlockConfirmId = $state<string | null>(null);
	referencedDetails = $state<TunnelReferencedError | null>(null);
	referencedTunnelName = $state('');
	detailId = $state<string | null>(null);
	singboxDetailTag = $state<string | null>(null);
	awgDiagnosticsTarget = $state<{ id: string; name: string; kind: 'awg' | 'system' } | null>(null);
	connectivitySettingsOpen = $state(false);
	connectivitySettingsTunnel = $state<TunnelListItem | null>(null);
	endpointVisibility = $state<Record<string, boolean>>({});
	adoptDialogOpen = $state(false);
	adoptingInterface = $state('');
	adoptError = $state('');
	adoptLoading = $state(false);
	confirmExternalDelete = $state<TunnelPageModalsContext['confirmExternalDelete']>(null);
	confirmExternalDeleteBusy = $state(false);
	dragOver = $state(false);
	importing = $state(false);
	exporting = $state(false);
	createModalOpen = $state(false);
	wizardPreselect = $state<WizardPreselect>('choose');
	liveActives = $state<Record<string, string>>({});
	trafficTick = $state(0);

	/** Страницу закрыли. */
	#left = false;

	constructor(src: TunnelsPageSources) {
		this.#src = src;

		$effect(() => () => {
			this.#left = true;
		});

		$effect(() => subscribeTraffic(() => (this.trafficTick += 1)));
		// Как на «Обзоре»: без истории скорость до второго опроса была бы нулём.
		$effect(() => {
			for (const t of src.awgList()) if (isManagedTunnelOn(t)) void loadHistory(t.id);
		});

		const liveIds = $derived(liveActiveIds(src.subscriptionsList()));
		$effect(() => watchLiveActives(liveIds, (actives) => (this.liveActives = actives)));
	}

	get awgList(): TunnelListItem[] {
		return this.#src.awgList();
	}
	get systemList(): SystemTunnel[] {
		return this.#src.systemList();
	}
	get singboxTunnelsList(): SingboxTunnel[] {
		return this.#src.singboxTunnelsList();
	}

	/** Системные, которые не дублируют управляемые панелью туннели. */
	readonly visibleSystemList = $derived.by(() => {
		const awg = this.#src.awgList();
		return this.#src
			.systemList()
			.filter((st) => !awg.some((mt) => (mt.ndmsName && mt.ndmsName === st.id) || (mt.interfaceName && mt.interfaceName === st.id)));
	});

	readonly subscriptionsActiveCards = $derived.by(() =>
		this.#src
			.subscriptionsList()
			// Selector-mode subs ship with activeMember="" — resolve first member instead of hiding the card.
			.filter((s) => s.enabled && (s.members?.length ?? 0) > 0)
			.map((s): SubscriptionActiveCardVM | null => {
				const tag = resolveSubscriptionMemberTag(s, this.liveActives[s.id] || null);
				let member = s.members?.find((mm) => mm.tag === tag);
				if (!member && isMockDevMode() && s.members?.length) {
					const first = s.members[0];
					member = tag ? { ...first, tag, label: first.label || tag } : first;
				}
				return member ? { subscription: s, activeMember: member } : null;
			})
			.filter((x): x is SubscriptionActiveCardVM => x !== null),
	);

	get rowView(): AwgRowView {
		return {
			endpointVisible: this.endpointVisible,
			connectivity: this.#src.connectivity(),
			pingChecking: this.pingChecking,
			toggleLoading: this.toggleLoading,
			deleteLoading: this.deleteLoading,
			latestRate: this.latestRate,
		};
	}

	// --- адрес сервера, трафик, сортировка ---

	endpointVisible = (scope: EndpointScope, id: string): boolean => this.endpointVisibility[`${scope}:${id}`] ?? false;

	toggleEndpointVisible = (scope: EndpointScope, id: string): void => {
		const key = `${scope}:${id}`;
		this.endpointVisibility = { ...this.endpointVisibility, [key]: !this.endpointVisibility[key] };
	};

	latestRate = (id: string): { rx: number; tx: number } => {
		void this.trafficTick;
		return getCurrentTrafficRate(id);
	};

	handleAwgSortChange = (key: AwgTunnelSortKey): void => awgTunnelTableSort.toggleSort(key);

	// --- детальные панели (?detail= / ?sbDetail=) ---

	syncFromUrl = (url: URL): void => {
		this.detailId = url.searchParams.get('detail') || null;
		this.singboxDetailTag = url.searchParams.get('sbDetail') || null;
	};

	#replaceUrl(set: [string, string] | null, ...remove: string[]): void {
		const url = new URL(window.location.href);
		if (set) url.searchParams.set(...set);
		for (const key of remove) url.searchParams.delete(key);
		history.replaceState(history.state, '', url);
	}

	openDetail = (id: string): void => {
		this.detailId = id;
		this.singboxDetailTag = null;
		this.#replaceUrl(['detail', id], 'sbDetail');
	};

	closeDetail = (): void => {
		this.detailId = null;
		this.#replaceUrl(null, 'detail');
	};

	openSingboxDetail = (tag: string): void => {
		this.singboxDetailTag = tag;
		this.detailId = null;
		this.#replaceUrl(['sbDetail', tag], 'detail');
	};

	closeSingboxDetail = (): void => {
		this.singboxDetailTag = null;
		this.#replaceUrl(null, 'sbDetail');
	};

	openAwgDiagnostics = (id: string, name: string, kind: 'awg' | 'system' = 'awg'): void => {
		this.awgDiagnosticsTarget = { id, name, kind };
	};

	closeAwgDiagnostics = (): void => {
		this.awgDiagnosticsTarget = null;
	};

	openConnectivitySettings = (tunnel: TunnelListItem): void => {
		this.connectivitySettingsTunnel = tunnel;
		this.connectivitySettingsOpen = true;
	};

	closeConnectivitySettings = (): void => {
		this.connectivitySettingsOpen = false;
		this.connectivitySettingsTunnel = null;
	};

	// --- туннели AWG ---

	markAsServer = async (id: string): Promise<void> => {
		try {
			await api.markServerInterface(id);
			// Системная строка уходит из списка туннелей — перечитать.
			tunnels.invalidate();
			notifications.success(m.tunnels_moved_to_servers({ name: id }));
		} catch (e) {
			notifyFailure((reason) => m.tunnels_move_to_servers_failed({ name: id, reason }), e);
		}
	};

	/** Имя для уведомлений: туннель могли уже убрать из списка. */
	#name(id: string): string {
		return this.awgList.find((t) => t.id === id)?.name || id;
	}

	checkPing = async (id: string): Promise<void> => {
		if (this.pingChecking[id]) return;
		this.pingChecking[id] = true;
		await checkTunnelLink(id, this.#name(id));
		this.pingChecking[id] = false;
	};

	handleToggleOnOff = async (id: string): Promise<void> => {
		const tunnel = this.awgList.find((t) => t.id === id);
		if (!tunnel) return;
		this.toggleLoading = { ...this.toggleLoading, [id]: true };
		await toggleTunnel(tunnel);
		const { [id]: _, ...rest } = this.toggleLoading;
		this.toggleLoading = rest;
	};

	requestDelete = (id: string): void => {
		this.deleteConfirmId = id;
	};

	// Замок (#818): включение — сразу, снятие — через подтверждение, чтобы
	// защиту нельзя было снять случайным кликом.
	handleLockClick = (id: string): void => {
		if (this.awgList.find((t) => t.id === id)?.locked) {
			this.unlockConfirmId = id;
			return;
		}
		void this.#setLock(id, true);
	};

	async #setLock(id: string, locked: boolean): Promise<void> {
		try {
			await api.setTunnelLock(id, locked);
			notifications.success(locked ? m.tunnels_lock_on_toast() : m.tunnels_lock_off_toast());
		} catch (e) {
			notifyFailure((reason) => m.tunnels_lock_failed({ name: this.#name(id), reason }), e);
		}
	}

	confirmUnlock = async (): Promise<void> => {
		const id = this.unlockConfirmId;
		this.unlockConfirmId = null;
		if (id) await this.#setLock(id, false);
	};

	handleDelete = async (id: string): Promise<void> => {
		this.deleteConfirmId = null;
		this.deleteLoading = { ...this.deleteLoading, [id]: true };
		const name = this.#name(id);
		const r = await removeTunnel({ id, name });
		if (r !== 'deleted' && r !== 'failed') {
			this.referencedDetails = r;
			this.referencedTunnelName = name;
		}
		const { [id]: _, ...rest } = this.deleteLoading;
		this.deleteLoading = rest;
	};

	// --- импорт и экспорт AWG ---

	handleExportAll = async (): Promise<void> => {
		this.exporting = true;
		try {
			const blob = await api.exportAllTunnels();
			const { downloadBlob } = await import('$lib/utils/download');
			downloadBlob(blob, 'awg-tunnels.zip');
		} catch (e) {
			notifyFailure((reason) => m.tunnels_export_failed({ reason }), e);
		} finally {
			this.exporting = false;
		}
	};

	handleDrop = (event: DragEvent): void => {
		event.preventDefault();
		this.dragOver = false;
		const file = event.dataTransfer?.files?.[0];
		if (file) void this.#importFile(file);
	};

	handleDragOver = (event: DragEvent): void => {
		event.preventDefault();
		// Перетаскивают ссылку или выделенный текст — не наше.
		this.dragOver = event.dataTransfer?.types.includes('Files') ?? false;
	};

	handleDragLeave = (event: DragEvent): void => {
		// Переход между элементами самого раздела — не уход с него.
		const to = event.relatedTarget;
		if (to instanceof Node && (event.currentTarget as Node).contains(to)) return;
		this.dragOver = false;
	};

	async #importFile(file: File): Promise<void> {
		this.importing = true;
		try {
			const content = await file.text();
			const name = file.name.replace(/\.conf$/i, '');
			const tunnel = await importAndEnable({ content, name, backend: autoBackend(this.#src.sysInfo()) });
			// Импорт идёт секунды: ушли со страницы — обратно не тащим.
			if (tunnel && !this.#left) void goto(`/tunnels/${tunnel.id}`);
		} catch (e) {
			notifyFailure((reason) => m.tunnel_import_failed({ reason }), e);
		} finally {
			this.importing = false;
		}
	}

	// --- найденные интерфейсы ---

	handleAdoptClick = (interfaceName: string): void => {
		this.adoptingInterface = interfaceName;
		this.adoptDialogOpen = true;
	};

	handleAdopt = async (data: { content: string; name: string }): Promise<void> => {
		this.adoptLoading = true;
		this.adoptError = '';
		try {
			const adopted = await tunnels.adoptExternal(this.adoptingInterface, data.content, data.name);
			adopted.warnings?.forEach((w) => notifications.warning(w));
			notifications.success(m.tunnels_adopted({ name: adopted.name }));
			this.adoptDialogOpen = false;
		} catch (e) {
			const f = failure(e);
			this.adoptError = m.tunnel_import_failed({ reason: [f.reason, f.details].filter(Boolean).join(': ') });
		} finally {
			this.adoptLoading = false;
		}
	};

	// Удаление чужого интерфейса необратимо и уносит адреса, маршруты и permit'ы
	// в политиках — подтверждение с описанием, по которому интерфейс опознают.
	handleExternalDelete = (interfaceName: string): void => {
		const ext = this.#src.externalList().find((t) => t.interfaceName === interfaceName);
		this.confirmExternalDelete = {
			interfaceName,
			label: ext?.description ? ` «${ext.description}»` : '',
			// Живой чужой туннель — отдельное предупреждение: снос оборвёт работающее.
			live: !!ext && externalActive(ext),
			conflictsWith: ext?.conflictsWith ?? '',
			address: ext?.addresses?.[0] ?? '',
		};
	};

	confirmExternalDeleteNow = async (): Promise<void> => {
		const target = this.confirmExternalDelete;
		if (!target) return;
		this.confirmExternalDeleteBusy = true;
		try {
			await api.deleteOrphanIface(target.interfaceName);
			notifications.success(m.tunnels_iface_deleted({ name: target.interfaceName }));
			this.confirmExternalDelete = null;
			await tunnels.refetch();
		} catch (e) {
			notifyFailure((reason) => m.tunnels_iface_delete_failed({ name: target.interfaceName, error: reason }), e);
		} finally {
			this.confirmExternalDeleteBusy = false;
		}
	};

	handleForeignUnmark = async (interfaceName: string): Promise<void> => {
		try {
			await api.unmarkForeignIface(interfaceName);
			notifications.success(m.tunnels_unmark_done({ name: interfaceName }));
			await tunnels.refetch();
		} catch (e) {
			notifyFailure((reason) => m.tunnels_unmark_failed({ name: interfaceName, error: reason }), e);
		}
	};

	// --- sing-box: мастер ---

	openWizard = (preselect: WizardPreselect): void => {
		this.wizardPreselect = preselect;
		this.createModalOpen = true;
	};
}
