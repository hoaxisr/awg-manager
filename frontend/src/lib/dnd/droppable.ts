export type Edge = 'before' | 'after';

export type DroppableOptions<T> = {
	data: T;
	scope: string;
	canDrop?: (source: unknown, target: T) => boolean;
	onDrop?: (source: unknown, target: T, edge: Edge) => void;
	edge?: Edge;
	/** awgm: слот — последним ребёнком цели (бросок «в конец» контейнера), а не соседом. */
	inside?: boolean;
};

export type DropTarget = {
	node: HTMLElement;
	options: DroppableOptions<unknown>;
};

const targets = new Set<DropTarget>();
let onGone: ((target: DropTarget) => void) | null = null;

export function dropTargets(scope: string): DropTarget[] {
	const out: DropTarget[] = [];
	for (const target of targets) if (target.options.scope === scope) out.push(target);
	return out;
}

export function whenTargetGone(fn: ((target: DropTarget) => void) | null) {
	onGone = fn;
}

export function droppable<T>(node: HTMLElement, options: DroppableOptions<T>) {
	const target: DropTarget = { node, options: options as DroppableOptions<unknown> };
	targets.add(target);
	node.dataset.awgmDroppable = options.scope;

	return {
		update(next: DroppableOptions<T>) {
			target.options = next as DroppableOptions<unknown>;
			node.dataset.awgmDroppable = next.scope;
		},
		destroy() {
			targets.delete(target);
			delete node.dataset.awgmDroppable;
			onGone?.(target);
		},
	};
}
