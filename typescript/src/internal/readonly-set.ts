export function freezeSet<T>(values: Iterable<T>): ReadonlySet<T> {
  const set = Object.freeze(new Set(values));
  return new Proxy(set, {
    get(target, key, view: ReadonlySet<T>): unknown {
      if (key === 'add' || key === 'delete' || key === 'clear') return undefined;
      if (key === 'forEach') {
        return (callback: (value: T, key: T, set: ReadonlySet<T>) => void, thisArg?: unknown) => {
          for (const value of target) callback.call(thisArg, value, value, view);
        };
      }
      if (key === 'constructor' || !Object.hasOwn(Set.prototype, key)) {
        return Reflect.get(target, key, view);
      }
      const property: unknown = Reflect.get(target, key, target);
      return typeof property === 'function' ? property.bind(target) : property;
    },
  });
}
