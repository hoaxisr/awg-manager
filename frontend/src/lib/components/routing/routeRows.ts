// Из чего строится `RouteTable`.
import type { StatusDotVariant } from '$lib/components/ui';

export interface RouteTarget {
	/** Имя значка (`EntityIcon`); точка бывает и рядом с ним. */
	icon?: string;
	dot?: StatusDotVariant;
	title: string;
	note?: string;
	/** Подпись — о неполадке. */
	warn?: boolean;
}

/** `key` — что угодно, по чему строку узнают после перестановки. */
export interface RouteRow<K = string> {
	key: K;
	/** Место в списке, с единицы, когда показаны не все строки. */
	n?: number;
	icons: string[];
	title: string;
	note?: string;
	/** Что не так со строкой. */
	bad?: string;
	/** Выключена. */
	off?: boolean;
	target: RouteTarget;
}

/** Слова владельца таблицы; `at` — место строки, с единицы. */
export interface RouteWords {
	what: string;
	where: string;
	up: (at: number) => string;
	down: (at: number) => string;
	moved: (to: { at: number; of: number }) => string;
}
