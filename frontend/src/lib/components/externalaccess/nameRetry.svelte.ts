import { applyPublications, type Publications } from '$lib/api/externalAccess';
import type { Loaded } from '$lib/utils/loaded.svelte';
import { Request } from '$lib/utils/request.svelte';

/** Раздел, в котором нажали «Повторить»: отказ показывается в нём. */
export type NameSection = 'panel' | 'names';

/** «Повторить» у неработающего имени: ядро проверяет сразу все, поэтому запрос один на страницу. */
export class NameRetry extends Request {
	from = $state<NameSection | null>(null);
	readonly #names: Loaded<Publications>;

	constructor(names: Loaded<Publications>) {
		super();
		this.#names = names;
	}

	async send(from: NameSection): Promise<void> {
		if (this.busy) return;
		this.from = from;
		// Список перечитывается до конца запроса: прежняя причина не мелькает.
		await this.run(async () => {
			await applyPublications();
			await this.#names.reload();
		});
	}
}
