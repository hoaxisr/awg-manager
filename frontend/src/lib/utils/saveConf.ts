import { downloadText } from './download';

/** `.conf` файлом `<имя>.conf`: знаки, запрещённые в именах файлов, — подчёркиванием. */
export function saveConf(name: string, conf: string): void {
	downloadText(`${name.replace(/[\\/:*?"<>|]/g, '_')}.conf`, conf);
}
