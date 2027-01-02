// Вместо `$lib/stores/notificationCenter`: записи ведёт панель, у своей копии они устарели бы сразу —
// каждое обращение читает хранилище заново.
import { createNotificationCenterStore, type CenterEntry } from '../stores/notificationCenter';

export type { CenterEntry };

export const notificationCenter = {
	subscribe: (run: (entries: CenterEntry[]) => void) => createNotificationCenterStore().subscribe(run),
	restore: (entries: CenterEntry[]) => createNotificationCenterStore().restore(entries),
};
