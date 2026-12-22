// Запросы модуля hello к /api/m/hello/…: успех — голое тело, ошибка — {code,message}.
// На $lib/api/clientCore не опирается: он пока разбирает конверт 2.x (В8),
// а модульный API отвечает по новому контракту.
const URL_NOTE = '/api/m/hello/note';

export interface HelloNote {
	note: string;
	tunnelsRunning: number;
}

export class HelloApiError extends Error {
	constructor(
		public code: string,
		message: string,
		public status: number,
	) {
		super(message);
		this.name = 'HelloApiError';
	}
}

async function fail(res: Response): Promise<never> {
	let code = 'unknown';
	let message = res.statusText;
	try {
		const body = await res.json();
		if (typeof body?.code === 'string') code = body.code;
		if (typeof body?.message === 'string') message = body.message;
	} catch {
		// Тело не JSON — остаются код и статус-строка по умолчанию.
	}
	throw new HelloApiError(code, message, res.status);
}

export async function getNote(): Promise<HelloNote> {
	const res = await fetch(URL_NOTE);
	if (!res.ok) return fail(res);
	return res.json();
}

export async function putNote(note: string): Promise<void> {
	const res = await fetch(URL_NOTE, {
		method: 'PUT',
		headers: { 'Content-Type': 'application/json' },
		body: JSON.stringify({ note }),
	});
	if (!res.ok) return fail(res);
}
