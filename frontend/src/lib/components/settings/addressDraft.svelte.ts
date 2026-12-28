// Черновик «Адреса панели»: помнит только тронутое.
import { listPublications } from '$lib/api/externalAccess';
import { getListen, putListen, type ListenView } from '$lib/api/listen';
import { onResourceInvalidated } from '$lib/stores/storeRegistry';
import { leave } from '$lib/utils/leave';
import { foreignHost, leadsToPanel } from '$lib/utils/keendns';
import { Loaded } from '$lib/utils/loaded.svelte';
import { onTabVisible } from '$lib/utils/onTabVisible';
import { confirmHref, isPrivatePanelAddress } from '$lib/utils/panelAddress';
import { Request } from '$lib/utils/request.svelte';

export interface AddressRow {
	id: string;
	label: string;
	address: string | null;
	/** Выбран, но на роутере такого интерфейса нет. */
	missing: boolean;
	checked: boolean;
}

/** Смена, которая ждёт подтверждения. */
export interface Waiting {
	/** Выбор, действовавший, когда смену начали: к нему и вернутся. */
	port: number;
	interfaces: string[];
	/** По часам браузера. */
	until: number;
	/** Ссылки подтверждения, если начали здесь; у чужой вкладки их нет. */
	links: string[];
}

const sameSet = (a: string[], b: string[]) => a.length === b.length && a.every((id) => b.includes(id));
const sameChoice = (a: ListenView, b: Waiting) => a.port === b.port && sameSet(a.interfaces, b.interfaces);

export class AddressDraft {
	server = new Loaded(async () => {
		const view = await getListen();
		this.#follow(view);
		return view;
	});
	/** Только для плашки о записях KeenDNS: не прочитались — плашки нет. */
	publications = new Loaded(listPublications);
	writing = new Request();
	waiting = $state.raw<Waiting | null>(null);
	/** Срок вышел на глазах: действует прежний адрес. */
	returned = $state(false);
	#edits = $state.raw<{ port?: string; interfaces?: string[] }>({});

	/** Менять нельзя: задан флагом или смену уже начали. */
	get locked(): boolean {
		const v = this.server.data;
		return !v || v.fixed || v.pending !== null || this.waiting !== null;
	}

	get port(): string {
		return this.#edits.port ?? String(this.server.data?.port ?? '');
	}

	get interfaces(): string[] {
		return this.#edits.interfaces ?? this.server.data?.interfaces ?? [];
	}

	get portValid(): boolean {
		return /^[1-9]\d{0,4}$/.test(this.port) && Number(this.port) <= 65535;
	}

	get portChanged(): boolean {
		return !this.locked && this.port !== String(this.server.data!.port);
	}

	get dirty(): boolean {
		if (this.locked) return false;
		return this.portChanged || !sameSet(this.interfaces, this.server.data!.interfaces);
	}

	/** Сети роутера и выбранные, которых на нём нет. */
	get rows(): AddressRow[] {
		const v = this.server.data;
		if (!v) return [];
		const now = this.interfaces;
		const known = new Set(v.choices.map((c) => c.id));
		const missing = [...new Set([...v.interfaces, ...now])].filter((id) => !known.has(id));
		return [
			...v.choices.map((c) => ({ ...c, missing: false })),
			...missing.map((id) => ({ id, label: id, address: null, missing: true })),
		].map((row) => ({ ...row, checked: now.includes(row.id) }));
	}

	/** Имена KeenDNS, чьи записи ведут на панель, а завело их не ядро. */
	get panelNames(): string[] {
		const view = this.server.data;
		const names = this.publications.data;
		if (!view || !names) return [];
		return leadsToPanel(names, view.addresses).map((r) => foreignHost(names, r.name).toLowerCase());
	}

	/** Имя, которое ведёт ядро: его запись сама следует за портом. */
	get ownName(): string | undefined {
		return this.publications.data?.panel?.fqdn?.toLowerCase();
	}

	/** Что будет после сохранения; `stays` — страница останется на своём адресе. null — сказать нечего. */
	get next(): { url: string; stays: boolean } | null {
		if (!this.dirty || !this.portValid) return null;
		// Порядок ядра в `urls` — по адресу.
		const hosts = this.rows
			.flatMap((r) => (r.checked && r.address ? [r.address] : []))
			.sort((a, b) => a.localeCompare(b, 'en', { numeric: true }));
		if (!hosts.length) return null;
		// По имени KeenDNS соединение идёт на 127.0.0.1, а он есть всегда.
		const here = [...hosts, ...this.panelNames, this.ownName].includes(location.hostname);
		if (!this.portChanged && here) return { url: location.origin, stays: true };
		return { url: `http://${hosts[0]}:${this.port}`, stays: false };
	}

	setPort(port: string): void {
		this.#edits = { ...this.#edits, port };
	}

	toggle(id: string, on: boolean): void {
		const rest = this.interfaces.filter((i) => i !== id);
		this.#edits = { ...this.#edits, interfaces: on ? [...rest, id] : rest };
	}

	reset = (): void => {
		this.#edits = {};
		this.writing.error = null;
	};

	/** Загрузка и подписки; возвращает остановку. */
	start(): () => void {
		const reload = () => {
			void this.server.reload();
			void this.publications.reload();
		};
		const off = [
			onResourceInvalidated('listen', reload),
			onResourceInvalidated('publications', reload),
			onTabVisible(reload),
		];
		reload();
		return () => {
			for (const fn of off) fn();
		};
	}

	/** Прочитанное: чужую смену запомнить, подтверждённую — забыть. */
	#follow(view: ListenView): void {
		if (view.pending) {
			const until = Date.now() + view.pending.leftSec * 1000;
			this.waiting = { port: view.port, interfaces: view.interfaces, until, links: this.waiting?.links ?? [] };
			this.returned = false;
		} else if (this.waiting && !sameChoice(view, this.waiting)) {
			this.waiting = null;
		}
	}

	/** Срок вышел: перечитать и сказать, чем кончилось. */
	async expired(): Promise<void> {
		const was = this.waiting;
		if (!was) return;
		this.waiting = null;
		await this.server.reload();
		const view = this.server.data;
		// Не прочиталось — что действует, неизвестно.
		this.returned = !this.server.error && !!view && !view.pending && sameChoice(view, was);
	}

	async save(): Promise<void> {
		const view = this.server.data;
		if (!view) return;
		await this.writing.run(async () => {
			const answer = await putListen({ port: Number(this.port), interfaces: this.interfaces });
			this.#edits = {};
			this.returned = false;
			if (!('token' in answer)) return this.server.set(answer);
			const until = Date.now() + answer.leftSec * 1000;
			const prev = [location.host, ...view.addresses].find(isPrivatePanelAddress) ?? '';
			const link = (base: string) => confirmHref(base, { token: answer.token, until, prev });
			if (answer.stays) return void leave(link(location.origin));
			// Без перехода: новый адрес из этой сети может не открываться.
			this.waiting = { port: view.port, interfaces: view.interfaces, until, links: answer.urls.map(link) };
		});
	}
}
