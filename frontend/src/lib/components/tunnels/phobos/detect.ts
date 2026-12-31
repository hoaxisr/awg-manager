// Что вставили в поле импорта: то, что разбирает PhobosWG, или обычная конфигурация (тогда `null`).

/** `text` — ссылка `phobos://` или `.conf` с `[instance]`; `link` — команда или адрес установки с панели. */
export type PhobosKind = 'text' | 'link';

export function phobosKind(content: string): PhobosKind | null {
	const s = content.trim();
	if (/^phobos:\/\//i.test(s) || /^\s*\[instance\]\s*$/im.test(s)) return 'text';
	// Секции — это файл: адрес внутри него установкой не является. `http://` модуль отвергает сам, со своим советом.
	if (/^\s*\[/m.test(s)) return null;
	return /https?:\/\/[^\s'"]+\/api\/install\//i.test(s) ? 'link' : null;
}

/** Узел панели из команды установки — для строки хода. Токен сюда не попадает. */
export const panelHost = (content: string): string => /https?:\/\/(?:[^\s/'"@]*@)?([^\s/:'"]+)/i.exec(content)?.[1] ?? '';
