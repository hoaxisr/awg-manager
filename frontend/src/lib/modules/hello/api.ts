// Запросы модуля hello — через общий транспорт ядра: 401 обрабатывает оболочка (MODULES.md §6).
import { apiFor } from '$lib/api/core';

const api = apiFor('hello');

export interface HelloNote {
	note: string;
	tunnelsRunning: number;
}

export function getNote(): Promise<HelloNote> {
	return api.get('/note');
}

export function putNote(note: string): Promise<void> {
	return api.put('/note', { note });
}
