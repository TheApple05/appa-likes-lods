"""Insert abrupt exits between real IO steps in a stand-alone test binary."""
from pathlib import Path

def instrument(body):
    cuts=[
        ('        self.file.write_all(&record)?;', '''        if fault_active("write-prefix"){
            self.file.write_all(&record[..10])?;
            stop_at("write-prefix");
        }
        if fault_active("write-payload") || fault_active("no-space") {
            self.file.write_all(&record[..record.len()-1])?;
            stop_at("write-payload");
            return Err(io::ErrorKind::StorageFull.into());
        }
        self.file.write_all(&record)?;
        stop_at("complete-unindexed");'''),
        ('        self.live += RECORD + u64::from(len);','''        self.live += RECORD + u64::from(len);
        stop_at("published");'''),
        ('            let mut new = Self::empty(file, key)?;','''            let mut new = Self::empty(file, key)?;
            stop_at("scratch-header");'''),
        ('                new.append(at, entry.revision, &self.read(entry)?)?;','''                new.append(at, entry.revision, &self.read(entry)?)?;
                stop_at("scratch-first");'''),
        ('            new.file.sync_all()?;','''            stop_at("before-sync");
            new.file.sync_all()?;
            stop_at("before-rename");'''),
        ('            fs::rename(&temp, path)?;','''            fs::rename(&temp, path)?;
            stop_at("after-rename");''')]
    for one,two in cuts:
        if body.count(one)!=1: raise ValueError(one)
        body=body.replace(one,two)
    return body+'\n'+Path(__file__).with_name('cache_faults.rs').read_text()
