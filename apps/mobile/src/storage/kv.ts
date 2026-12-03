/*
 * Plain app storage for what is not secret: the list of homes (id, name,
 * address), each home's cached reads and outbox (ADR-010 section 7).
 */
import AsyncStorage from '@react-native-async-storage/async-storage';

export interface KeyValue {
  get(key: string): Promise<string | null>;
  set(key: string, value: string): Promise<void>;
  remove(key: string): Promise<void>;
}

export const kv: KeyValue = {
  get: (key) => AsyncStorage.getItem(key),
  set: (key, value) => AsyncStorage.setItem(key, value),
  remove: (key) => AsyncStorage.removeItem(key),
};
