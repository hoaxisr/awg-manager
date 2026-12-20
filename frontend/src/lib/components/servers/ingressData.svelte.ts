// Данные страниц «Серверов», которых нет в сторе servers: статусы VLESS,
// Telegram и CDN-диспетчера, настройки входящих sing-box и сегменты LAN.
// Каждая страница загружает только нужное; SSE перечитывает только то,
// что уже загружено. Таймеров нет.
import { m } from '$lib/i18n';
import { api } from '$lib/api/client';
import { notifications } from '$lib/stores/notifications';
import { onResourceInvalidated } from '$lib/stores/storeRegistry';
import { createIngressMutationLock } from '$lib/utils/ingressMutation';
import type { XrayStatus, TgWebProxyStatus, CDNDispatcherConfig } from '$lib/types';

type StatusKey = 'xray' | 'tg' | 'dispatcher';

const errorText = (e: unknown) => (e instanceof Error ? e.message : m.common_error());

export class IngressData {
	xray = $state<XrayStatus | null>(null);
	tg = $state<TgWebProxyStatus | null>(null);
	dispatcher = $state<CDNDispatcherConfig | null>(null);
	singboxIngress = $state<string[]>([]);
	engine = $state<'sing-box' | 'firc'>('sing-box');
	/** singboxIngress прочитан хотя бы раз: до этого «выкл» — не данные, а пустое начальное значение. */
	ingressLoaded = $state(false);
	lanSegments = $state<{ value: string; label: string }[]>([]);
	loadError = $state<Record<StatusKey, string | null>>({ xray: null, tg: null, dispatcher: null });

	/** Последовательная запись ingressInterfaces (чтение-правка-запись без потерь). */
	readonly ingressLock = createIngressMutationLock();

	// Что страница уже запросила — только это перечитывает SSE.
	#loaded = new Set<StatusKey | 'ingress'>();

	// Сбой перечитывания оставляет прежние данные: страница не проваливается
	// в ошибку из-за одного неудачного обновления.
	async #loadStatus(key: StatusKey, load: () => Promise<void>) {
		this.#loaded.add(key);
		try {
			await load();
			this.loadError[key] = null;
		} catch (e) {
			this.loadError[key] = errorText(e);
		}
	}

	loadXray() {
		return this.#loadStatus('xray', async () => {
			this.xray = await api.getXrayServerStatus();
		});
	}

	loadTg() {
		return this.#loadStatus('tg', async () => {
			this.tg = await api.getTgWebProxyStatus();
		});
	}

	loadDispatcher() {
		return this.#loadStatus('dispatcher', async () => {
			this.dispatcher = await api.getDispatcherConfig();
		});
	}

	async loadIngressSettings() {
		this.#loaded.add('ingress');
		try {
			const s = await api.singboxRouterGetSettings();
			this.singboxIngress = s.ingressInterfaces ?? [];
			this.engine = s.routingEngine === 'firc' ? 'firc' : 'sing-box';
			this.ingressLoaded = true;
		} catch (e) {
			notifications.error(e instanceof Error ? e.message : m.servers_page_egress_load_failed());
		}
	}

	async loadLanSegments() {
		try {
			const segs = await api.listManagedLANSegments();
			this.lanSegments = segs.map((s) => ({ value: s.name, label: s.label || s.name }));
		} catch {
			this.lanSegments = [];
		}
	}

	/** servers.ingress — правки и рантайм VLESS/Telegram/диспетчера; firc — смена движка. */
	subscribe(): () => void {
		const offIngress = onResourceInvalidated('servers.ingress', () => {
			if (this.#loaded.has('xray')) void this.loadXray();
			if (this.#loaded.has('tg')) void this.loadTg();
			if (this.#loaded.has('dispatcher')) void this.loadDispatcher();
			if (this.#loaded.has('ingress')) void this.loadIngressSettings();
		});
		const offFirc = onResourceInvalidated('firc', () => {
			if (this.#loaded.has('ingress')) void this.loadIngressSettings();
		});
		return () => {
			offIngress();
			offFirc();
		};
	}
}
