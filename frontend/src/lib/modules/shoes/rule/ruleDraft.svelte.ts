// Правило, пока его правят: что набрано, отмечено и выбрано, и что из этого выйдет по «Готово».
import { CATALOG, coveredBy, setById, setOfUrl } from '$lib/components/routing/sets/sets';
import type { Model, Rule } from '../api';
import { listOfSet } from '../catalog';
import { edited, emptyRule, noTarget, parseEntries, parseSites } from '../model';

const union = (a: string[], b: string[]) => [...a, ...b.filter((x) => !a.includes(x))];

export class RuleDraft {
	readonly from: Rule;
	sites = $state.raw<string[]>([]);
	exact = $state.raw<string[]>([]);
	nets = $state.raw<string[]>([]);
	/** Набранное в поле и ещё не ставшее метками. */
	entry = $state('');
	/** Правка текстом: сайты и адреса одним полем; `null` — метками. */
	bulk = $state<string | null>(null);
	/** Поле точных имён при правке текстом. */
	exactText = $state('');
	ruleSets = $state.raw<string[]>([]);
	/** Отмеченные наборы, которых в модели ещё нет: живут здесь до «Готово». */
	picked = $state.raw<string[]>([]);
	/** Сайты компонента «Автосписок»: здесь их только снимают, ставит его страница. */
	autolist = $state(false);
	target: Rule['target'] = $state.raw({ tunnel: '' });
	quic = $state(false);
	title = $state('');
	#model: () => Model;

	constructor(from: Rule, model: () => Model) {
		this.from = from;
		this.#model = model;
		this.sites = from.domainSuffixes;
		this.exact = from.domains;
		this.nets = from.ipCidrs;
		this.ruleSets = from.ruleSets;
		this.autolist = from.autolist ?? false;
		this.target = from.target;
		this.quic = from.quic;
		this.title = from.title ?? '';
	}

	/** Текст поля «Править текстом», пока его не трогали. */
	#joined = () => [...this.sites, ...this.nets].join('\n');

	/** Что выйдет из полей; нетронутый текст — значения как есть. */
	readonly result = $derived.by(() => {
		const { sites, nets, bulk } = this;
		if (bulk === null) {
			const added = parseEntries(this.entry, { sites, nets });
			return { sites: union(sites, added.sites), exact: this.exact, nets: union(nets, added.nets), errors: added.errors, exactErrors: [] };
		}
		const text = bulk === this.#joined() ? { sites, nets, errors: [] } : parseEntries(bulk, { sites, nets });
		const exact = edited(this.exactText, this.exact, parseSites);
		return { sites: text.sites, exact: exact.values, nets: text.nets, errors: text.errors, exactErrors: exact.errors };
	});

	readonly next = $derived.by<Rule>(() => ({
		...this.from,
		domainSuffixes: this.result.sites,
		domains: this.result.exact,
		ipCidrs: this.result.nets,
		ruleSets: this.ruleSets,
		autolist: this.autolist || undefined,
		quic: this.quic,
		target: this.target,
		title: this.title.trim() || undefined,
	}));

	/** Наборы, отмеченные в правиле: ещё не списки и уже списки. */
	readonly setIds = $derived.by(() => [
		...this.picked,
		...this.#model().ruleSets.flatMap((x) => (this.ruleSets.includes(x.tag) ? (setOfUrl(x.url)?.id ?? []) : [])),
	]);

	/** Из них — то, что надо добавить: вложенное в другой отмеченный набор не нужно. */
	readonly newSets = $derived(this.picked.filter((id) => !coveredBy(id, this.setIds) && CATALOG.some((x) => x.id === id)));

	readonly bad = $derived(this.result.errors.length + this.result.exactErrors.length > 0);
	readonly empty = $derived(emptyRule(this.next) && this.picked.length === 0);
	readonly noTarget = $derived(noTarget(this.target));

	readonly touched = $derived.by(() => {
		const same = (a: string[], b: string[]) => a.join('\n') === b.join('\n');
		const { from } = this;
		return (
			this.entry !== '' ||
			(this.bulk !== null && (this.bulk !== this.#joined() || this.exactText !== this.exact.join('\n'))) ||
			this.picked.length > 0 ||
			!same(this.sites, from.domainSuffixes) ||
			!same(this.exact, from.domains) ||
			!same(this.nets, from.ipCidrs) ||
			!same(this.ruleSets, from.ruleSets) ||
			this.autolist !== (from.autolist ?? false) ||
			this.target !== from.target ||
			this.quic !== from.quic ||
			this.title.trim() !== (from.title ?? '')
		);
	});

	/** Поле — в метки; неверное остаётся в нём. */
	add(text = this.entry): void {
		const added = parseEntries(text, { sites: this.sites, nets: this.nets });
		this.sites = union(this.sites, added.sites);
		this.nets = union(this.nets, added.nets);
		this.entry = added.errors.map((e) => e.text).join(' ');
	}

	toText(): void {
		// Набранное в поле — тоже в текст.
		this.add();
		this.bulk = [this.#joined(), this.entry].filter(Boolean).join('\n');
		this.entry = '';
		this.exactText = this.exact.join('\n');
	}

	toLabels(): void {
		const { sites, exact, nets, errors } = this.result;
		this.sites = sites;
		this.exact = exact;
		this.nets = nets;
		this.entry = errors.map((e) => e.text).join(' ');
		this.bulk = null;
	}

	/** Набор отмечают и снимают: у списка модели это его тег, у нового набора — сам набор. */
	setOn(id: string, on: boolean): void {
		const set = setById(id)!;
		const tag = listOfSet(this.#model(), set.url)?.tag;
		if (tag !== undefined) this.listOn(tag, on);
		if (!on) this.picked = this.picked.filter((x) => x !== id);
		else if (tag === undefined) this.picked = [...this.picked, id];
	}

	listOn(tag: string, on: boolean): void {
		this.ruleSets = on ? union(this.ruleSets, [tag]) : this.ruleSets.filter((x) => x !== tag);
	}

	/** Набор, ставший списком, отмеченным набором быть перестаёт. */
	addLists = (tags: string[]): void => {
		this.ruleSets = union(this.ruleSets, tags);
		this.picked = this.picked.filter((id) => !tags.includes(listOfSet(this.#model(), setById(id)!.url)?.tag ?? ''));
	};
}
