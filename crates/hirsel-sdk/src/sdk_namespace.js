/** @typedef {{modules: Record<string, Namespace>, entries: Record<string, unknown>}} Namespace */
/** @returns {Namespace} */
const namespace = () => Object.assign(Object.create(null), {
  modules: Object.create(null), entries: Object.create(null),
});
/** @param {Namespace} root @param {string[]} module */
const entryDict = (root, module) => module.reduce((node, part) => node.modules[part] ??= namespace(), root).entries;
