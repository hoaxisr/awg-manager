// Черновик «Адреса панели»: помнит только тронутое.
import { listPublications } from '$lib/api/externalAccess';
import { getListen, putListen, type ListenView } from '$lib/api/listen';
import { onResourceInvalidated } from '$lib/stores/storeRegistry';
import { leave } from '$lib/utils/leave';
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

/** Смена ждёт подтверждения по другому адресу. */
export interface Move {
	links: string[];
	until: number;
}

/** `until` — по часам браузера: от него отсчёт. */
const stamp = (v: ListenView) => ({ ...v, until: v.pending ? Date.now() + v.pending.leftSec * 1000 : 0 });

export class AddressDraft {
	server = new Loaded(async () => stamp(await getListen()));
	/** Только для плашки о записях KeenDNS: не прочитались — плашки нет. */
	publications = new Loaded(listPublications);
	writing = new Request();
	move = $state.raw<Move | null>(null);
	#edits = $state.raw<{ port?: string; interfaces?: string[] }>({});

	/** Менять нельзя: задан флагом или смену уже начали. */
	get locked(): boolean {
		const v = this.server.data;
		return !v || v.fixed || v.pending !== null;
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
		const saved = this.server.data!.interfaces;
		const now = this.interfaces;
		return this.portChanged || now.length !== saved.length || now.some((id) => !saved.includes(id));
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

	/** Куда уйдёт панель после сохранения; пусто — сказать нечего. */
	get nextUrl(): string {
		if (!this.dirty || !this.portValid) return '';
		// Порядок ядра в `urls` — по адресу; свой адрес, если он остаётся, впереди.
		const hosts = this.rows
			.flatMap((r) => (r.checked && r.address ? [r.address] : []))
			.sort((a, b) => a.localeCompare(b, 'en', { numeric: true }));
		const host = hosts.includes(location.hostname) ? location.hostname : hosts[0];
		return host ? `http://${host}:${this.port}` : '';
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

	async save(): Promise<void> {
		const view = this.server.data;
		if (!view) return;
		await this.writing.run(async () => {
			const answer = await putListen({ port: Number(this.port), interfaces: this.interfaces });
			this.#edits = {};
			if (!('token' in answer)) return this.server.set(stamp(answer));
			const until = Date.now() + answer.leftSec * 1000;
			const prev = [location.host, ...view.addresses].find(isPrivatePanelAddress) ?? '';
			const bases = answer.stays ? [location.origin] : answer.urls;
			const links = bases.map((base) => confirmHref(base, { token: answer.token, until, prev }));
			// Новый адрес может не открыться (сеть не та): ссылки и отсчёт остаются на странице.
			if (!answer.stays) this.move = { links, until };
			leave(links[0]);
		});
	}
}
