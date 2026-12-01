import type { TwinnyAgentCardMessage } from "../lark/cards.js";

interface Tracker {
  changes: number[];
  base: number;
  valid: boolean;
}

const trackers = new WeakMap<TwinnyAgentCardMessage[], Tracker>();

// Only manager-owned arrays use this wrapper. Mutations are recorded even when
// an existing item is edited, so an append can be distinguished from a rewrite.
export function trackCardItems(input: TwinnyAgentCardMessage[]): TwinnyAgentCardMessage[] {
  if (trackers.has(input)) return input;
  const tracker: Tracker = { changes: [], base: 0, valid: true };
  const record = (index: number) => {
    tracker.changes.push(index);
    if (tracker.changes.length > 1024) {
      tracker.changes.splice(0, 512);
      tracker.base += 512;
    }
  };
  const wrap = (value: TwinnyAgentCardMessage): TwinnyAgentCardMessage => {
    if (!value || Object.getPrototypeOf(value) !== Object.prototype || Reflect.ownKeys(value).some((key) => {
      const descriptor = Object.getOwnPropertyDescriptor(value, key);
      return typeof key !== "string" || !descriptor || !("value" in descriptor) || !descriptor.enumerable ||
        (descriptor.value !== null && !["string", "number", "boolean", "undefined"].includes(typeof descriptor.value));
    })) {
      tracker.valid = false;
      return value;
    }
    return new Proxy({ ...value }, {
      set(target, key, next) {
        if (next !== null && !["string", "number", "boolean", "undefined"].includes(typeof next)) tracker.valid = false;
        record(0);
        return Reflect.set(target, key, next);
      },
      defineProperty(target, key, descriptor) {
        tracker.valid = false;
        record(0);
        return Reflect.defineProperty(target, key, descriptor);
      },
      deleteProperty(target, key) {
        record(0);
        return Reflect.deleteProperty(target, key);
      },
      setPrototypeOf(target, prototype) {
        tracker.valid = false;
        return Reflect.setPrototypeOf(target, prototype);
      }
    });
  };
  const target = input.map(wrap);
  const tracked = new Proxy(target, {
    set(array, key, value) {
      if (key === "length") {
        if (value < array.length) record(value);
        return Reflect.set(array, key, value);
      }
      const index = typeof key === "string" && /^(0|[1-9]\d*)$/.test(key) ? Number(key) : -1;
      if (index < 0 || index > array.length) tracker.valid = false;
      record(index < 0 ? 0 : index);
      return Reflect.set(array, key, index < 0 ? value : wrap(value));
    },
    deleteProperty(array, key) {
      record(0);
      return Reflect.deleteProperty(array, key);
    },
    defineProperty(array, key, descriptor) {
      tracker.valid = false;
      record(0);
      return Reflect.defineProperty(array, key, descriptor);
    },
    setPrototypeOf(array, prototype) {
      tracker.valid = false;
      return Reflect.setPrototypeOf(array, prototype);
    }
  });
  trackers.set(tracked, tracker);
  return tracked;
}

export function cardItemsMarker(items: TwinnyAgentCardMessage[]): { items: TwinnyAgentCardMessage[]; length: number; version: number } | undefined {
  const tracker = trackers.get(items);
  return tracker?.valid ? { items, length: items.length, version: tracker.base + tracker.changes.length } : undefined;
}

export function cardItemsAppendOnly(items: TwinnyAgentCardMessage[], marker: { items: TwinnyAgentCardMessage[]; length: number; version: number }): boolean {
  const tracker = trackers.get(items);
  if (!tracker?.valid || marker.items !== items || items.length < marker.length || marker.version < tracker.base) return false;
  for (let i = marker.version - tracker.base; i < tracker.changes.length; i++) {
    if (tracker.changes[i]! < marker.length) return false;
  }
  return true;
}
