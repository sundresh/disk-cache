use memmap::{Mmap, MmapOptions};
use std::fs::File;
use std::future::ready;
use std::io::{Seek, Write};
use std::path::Path;
use stream_dup::BackingStore;
use tempfile::tempfile;

fn len(file: &mut File) -> std::io::Result<usize> {
    file.seek(std::io::SeekFrom::End(0))?;
    let len = file.stream_position()? as usize;
    file.rewind()?;
    return Ok(len);
}

fn mmap_file_with_capacity(file: &File, capacity: usize) -> std::io::Result<Mmap> {
    let mut mmap_options = MmapOptions::new();
    mmap_options.len(capacity);
    let mmap = unsafe { mmap_options.map(&file)? };
    return Ok(mmap);
}

#[derive(Clone)]
enum FileBackingStoreError {
    ExtendMmapFailed,
    FileWriteFailed,
    NoFileConfigured,
    FileNotWritable,
}

struct FileState {
    len: usize,
    capacity: usize,
    file: File,
    mmap: Mmap,
}

struct FileBackingStore<const block_size: usize> {
    writable: bool,
    file_state: Option<FileState>,
}

impl<const block_size: usize> FileBackingStore<block_size> {
    fn create_new(file_path: &Path, capacity: usize) -> std::io::Result<Self> {
        let file = File::create_new(file_path)?;
        let mmap = mmap_file_with_capacity(&file, capacity)?;
        Ok(Self { writable: true, file_state: Some(FileState { len: 0, capacity, file, mmap, }), })
    }

    fn open(file_path: &Path) -> std::io::Result<Self> {
        let mut file = File::open(file_path)?;
        let len = len(&mut file)?;
        let mmap = mmap_file_with_capacity(&file, len)?;
        file.seek(std::io::SeekFrom::End(0));
        Ok(Self { writable: true, file_state: Some(FileState { len, capacity: len, file, mmap, }), })
    }

    fn extend_mmap(&mut self, new_capacity: usize) -> std::io::Result<()> {
        if let Some(file_state) = self.file_state.as_mut() {
            if new_capacity > file_state.capacity {
                file_state.mmap = mmap_file_with_capacity(&file_state.file, new_capacity)?;
                file_state.capacity = new_capacity;
            }
        } else {
            let file = tempfile()?;
            let mmap = mmap_file_with_capacity(&file, new_capacity)?;
            self.file_state = Some(FileState { len: 0, capacity: new_capacity, file, mmap, });
        }
        Ok(())
    }
}

impl<const block_size: usize> Default for FileBackingStore<block_size> {
    fn default() -> Self {
        Self { writable: true, file_state: None, }
    }
}

impl<const block_size: usize> BackingStore<FileBackingStoreError> for FileBackingStore<block_size> {
    type Index = usize;
    type Item = Vec<u8>;

    fn get(&self, index: Self::Index) -> impl Future<Output = Option<(Self::Item, Self::Index)>> {
        if let Some(file_state) = self.file_state.as_ref() && index < file_state.len {
            let next_index = usize::min(index + block_size, file_state.len);
            return ready(Some((file_state.mmap[index..next_index].to_vec(), next_index)));
        } else {
            return ready(None);
        }
    }

    fn try_append(&mut self, item: Self::Item) -> impl Future<Output = Result<(), FileBackingStoreError>> {
        if self.writable {
            if self.file_state.is_none() {
                if self.extend_mmap(item.len()).is_err() {
                    return ready(Err(FileBackingStoreError::ExtendMmapFailed));
                }
            } else if let Some(file_state) = self.file_state.as_ref() && file_state.len + item.len() > file_state.capacity {
                if self.extend_mmap(usize::max(file_state.len + item.len(), file_state.capacity * 2)).is_err() {
                    return ready(Err(FileBackingStoreError::ExtendMmapFailed));
                }
            }
            if let Some(file_state) = self.file_state.as_mut() {
                if file_state.file.write_all(&item).is_err() {
                    return ready(Err(FileBackingStoreError::FileWriteFailed));
                }
                return ready(Ok(()));
            } else {
                return ready(Err(FileBackingStoreError::NoFileConfigured));
            }
        } else {
            return ready(Err(FileBackingStoreError::FileNotWritable));
        }
    }
}

////////////////////////////////////////////////////////////////////////////////////////////////////
// Tests

#[cfg(test)]
mod tests {
    use std::{fs::OpenOptions, io::{Read, Write}};
    use tempfile::NamedTempFile;
    use super::*;

    #[test]
    fn test_mmap() -> std::io::Result<()> {
        let temp_file_path = NamedTempFile::new()?;
        println!("Before `File::create_new({:?})`", &temp_file_path);
        let mut temp_file_write = OpenOptions::new().read(true).write(true).open(temp_file_path.as_ref())?;
        println!("After `File::create_new`");
        temp_file_write.write("hello\n".as_bytes())?;
        temp_file_write.sync_data()?;

        let mut mmap_options = MmapOptions::new();
        mmap_options.len(1024);
        println!("BEFORE -----------------------");
        let mmap = unsafe { mmap_options.map(&temp_file_write)? };
        println!("AFTER  -----------------------");

        println!("1. {:?}", str::from_utf8(&mmap[0..12]));

        // Append to the file with write().
        temp_file_write.write("there\n".as_bytes())?;

        // Check that the mmaped area includes the appended text.
        println!("2. {:?}", str::from_utf8(&mmap[0..12]));

        // Extend the file and then write into the end of the mmaped area.
        temp_file_write.set_len(17)?;
        let mut mmap_mut = mmap.make_mut()?;
        mmap_mut[12..16].copy_from_slice("you\n".as_bytes());

        // Read directly from the file to see what was written.
        let mut temp_file_read = File::open(&temp_file_path)?;
        let mut buf = [0u8; 16];
        temp_file_read.read(&mut buf)?;
        println!("3. {:?}", str::from_utf8(&buf));

        Ok(())
    }
}
