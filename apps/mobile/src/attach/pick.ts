/*
 * The three ways to pick an attachment (app-design, "Attachments"): Photo library and Camera
 * (expo-image-picker) and Files (expo-document-picker). Photos come as JPEG: the library's HEIC
 * originals are transcoded (`preferredAssetRepresentationMode: compatible`, and `quality` below 1
 * re-encodes), since agents cannot read HEIC. Each resolves to the picked files, or [] when the
 * user cancelled; a refused permission throws with what to do.
 */
import * as DocumentPicker from 'expo-document-picker';
import * as ImagePicker from 'expo-image-picker';

import { fileName, MAX_ATTACHMENTS, type PickedFile } from './model';

export type PickSource = 'library' | 'camera' | 'files';

const PHOTO_OPTIONS: ImagePicker.ImagePickerOptions = {
  mediaTypes: ['images'],
  quality: 0.85,
  exif: false,
  preferredAssetRepresentationMode: ImagePicker.UIImagePickerPreferredAssetRepresentationMode.Compatible,
};

function fromImage(asset: ImagePicker.ImagePickerAsset): PickedFile {
  const mime = asset.mimeType && !/hei[cf]/i.test(asset.mimeType) ? asset.mimeType : 'image/jpeg';
  // A transcoded photo keeps its HEIC name on some iOS versions: name it for what it is.
  const name = fileName(asset.fileName, mime).replace(/\.hei[cf]$/i, '.jpg');
  return { uri: asset.uri, name, mime, size: asset.fileSize ?? null, width: asset.width, height: asset.height };
}

/** Picks up to `room` files from `source`. */
export async function pickFiles(source: PickSource, room = MAX_ATTACHMENTS): Promise<PickedFile[]> {
  if (room <= 0) return [];
  if (source === 'files') {
    const result = await DocumentPicker.getDocumentAsync({ multiple: room > 1, copyToCacheDirectory: true });
    if (result.canceled) return [];
    return result.assets.slice(0, room).map((a) => ({ uri: a.uri, name: fileName(a.name, a.mimeType ?? 'application/octet-stream'), mime: a.mimeType ?? 'application/octet-stream', size: a.size ?? null }));
  }
  if (source === 'camera') {
    const permission = await ImagePicker.requestCameraPermissionsAsync();
    if (!permission.granted) throw new Error('Sambl may not use the camera. Allow it in the iPhone Settings > Sambl > Camera.');
    const result = await ImagePicker.launchCameraAsync(PHOTO_OPTIONS);
    return result.canceled ? [] : result.assets.slice(0, 1).map(fromImage);
  }
  const result = await ImagePicker.launchImageLibraryAsync({ ...PHOTO_OPTIONS, allowsMultipleSelection: room > 1, selectionLimit: room });
  return result.canceled ? [] : result.assets.slice(0, room).map(fromImage);
}
