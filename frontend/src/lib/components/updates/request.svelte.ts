/** Запрос по действию пользователя: пока он в полёте, второго нет; отказ хранится до следующего. */
export class Request {
	busy = $state(false);
	error = $state.raw<unknown>(null);

	/** `true` — принят. */
	async run(send: () => Promise<unknown>): Promise<boolean> {
		if (this.busy) return false;
		this.busy = true;
		this.error = null;
		try {
			await send();
			return true;
		} catch (e) {
			this.error = e;
			return false;
		} finally {
			this.busy = false;
		}
	}
}
