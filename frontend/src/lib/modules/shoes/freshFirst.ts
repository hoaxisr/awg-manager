/**
 * Чтение списка подключений: `true` просит свежий — только на действие человека. Пока он в пути, чтения по
 * событиям ждут: ответ из прежней карты ядра обогнал бы его и отменил.
 */
export function freshFirst(read: (fresh: boolean) => Promise<void>): (fresh?: boolean) => Promise<void> {
	let asking: Promise<void> | null = null;
	return (fresh = false) => {
		if (asking) return fresh ? asking : asking.then(() => read(false));
		if (!fresh) return read(false);
		return (asking = read(true).finally(() => (asking = null)));
	};
}
