// Файл `.conf` из браузера: прочитать или сказать, почему нет.
import { BODY_MAX } from '$lib/api/tunnels';
import { notifications } from '$lib/stores/notifications';
import { m } from '$lib/i18n';

export interface ConfFile {
	/** Имя файла без расширения — подсказка для названия туннеля. */
	name: string;
	content: string;
}

export async function readConfFile(file: File): Promise<ConfFile | null> {
	// Ядро тело длиннее не примет; читать такое незачем.
	if (file.size > BODY_MAX) {
		notifications.error(m.tunnel_new_conf_too_large());
		return null;
	}
	let content: string;
	try {
		content = await file.text();
	} catch {
		notifications.error(m.tunnels_read_file_failed());
		return null;
	}
	if (!content.trim()) {
		notifications.error(m.tunnel_edit_import_file_empty_toast({ name: file.name }));
		return null;
	}
	return { name: file.name.replace(/\.conf$/i, ''), content };
}

let dropped: ConfFile | null = null;

/** Файл, брошенный на список, — странице создания. В памяти, а не в адресе и истории: внутри ключи. */
export const handOver = (file: ConfFile): void => void (dropped = file);
export function takeHandedOver(): ConfFile | null {
	const file = dropped;
	dropped = null;
	return file;
}
