// Ответы модуля policies (rust/crates/awgm-mod-policies/BEHAVIOR.md).
export interface Exit {
	interface: string;
	/** Туннель без связи: ядро убрало его и вернёт на это же место. */
	held: boolean;
}

export interface Policy {
	name: string;
	title: string;
	/** `false` — только чтение. */
	standard: boolean;
	standalone: boolean;
	rev: string;
	exits: Exit[];
	devices: string[];
	segments: string[];
}

export type Owner =
	| { kind: 'tunnel'; id: string }
	| { kind: 'module'; name: string; title: { ru: string; en: string } }
	| { kind: 'router' };

export interface Connection {
	interface: string;
	title: string;
	owner: Owner;
	up: boolean;
}

export interface Device {
	mac: string;
	name: string;
	address: string;
	online: boolean;
	registered: boolean;
	policy?: string;
}

export interface State {
	policies: Policy[];
	connections: Connection[];
	devices: Device[];
	/** Почему в `devices` только назначенные политикам и без имён: список роутера не прочитан. */
	devicesReason?: { code: string; message: string };
	/** Имена интерфейсов из `segments`; без имени ключа нет. */
	segments: Record<string, string>;
	/** Политика → движки, чьи правила её называют. */
	inRules: Record<string, string[]>;
}

export interface PolicyChange {
	description?: string;
	standalone?: boolean;
	exits?: string[];
	/** Согласие оставить устройства без выходов. */
	empty?: true;
}

export interface DeviceFailed {
	mac: string;
	message: string;
}
