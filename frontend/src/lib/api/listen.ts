// Адрес панели (docs/rust/behavior/listen.md, «Ручки»).
import { coreFetch } from './core';

export interface ListenChoice {
	id: string;
	label: string;
	/** null — у сети сейчас нет адреса. */
	address: string | null;
}

export interface ListenView {
	port: number;
	interfaces: string[];
	/** Где ядро слушает, вместе с 127.0.0.1. */
	addresses: string[];
	pending: { leftSec: number } | null;
	choices: ListenChoice[];
	/** Адрес задан флагом `--listen`, менять нечего. */
	fixed: boolean;
}

export interface ListenChange {
	token: string;
	leftSec: number;
	urls: string[];
	/** Адрес, с которого просили, остаётся. */
	stays: boolean;
}

export const getListen = () => coreFetch<ListenView>('/api/listen');
/** Тот же набор — 200 с телом `getListen`, смена — 202 с токеном. */
export const putListen = (body: { port: number; interfaces: string[] }) =>
	coreFetch<ListenView | ListenChange>('/api/listen', { method: 'PUT', body });
export const confirmListen = (token: string) =>
	coreFetch<void>('/api/listen/confirm', { method: 'POST', body: { token } });
