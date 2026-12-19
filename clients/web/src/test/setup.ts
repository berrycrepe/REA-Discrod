// `fake-indexeddb` gives the store and outbox tests a real IndexedDB implementation rather
// than a mock of Dexie: the persistence rules in RECON_SPEC.md §13.3 are about what survives
// a reload, and a mocked database cannot tell you that.
import "fake-indexeddb/auto";
