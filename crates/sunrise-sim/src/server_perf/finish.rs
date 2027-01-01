use super::*;

impl Session {
    /// Writes final fields, samples (when any) and `Stop`, closes the file and applies retention.
    pub(super) fn finish(
        mut self,
        stopped: Option<Stopped>,
        stop_t: f64,
        reason: StopReason,
        mut overhead: Overhead,
        samples_missing: bool,
        final_fields: Vec<Field>,
    ) -> std::io::Result<Saved> {
        let sent = (|| {
            if self.writer_closed {
                return Err(std::io::ErrorKind::BrokenPipe.into());
            }
            let done = stopped.map(|stopped| {
                stopped.finish(self.side, self.unit, &self.block_names, &mut self.strings)
            });
            for entry in self
                .pending_strings
                .drain(..)
                .chain(self.strings.take_new(self.side))
            {
                self.tx.send_required(Field::String(entry))?;
            }
            for def in self.pending_counter_defs.drain(..) {
                self.tx.send_required(Field::CounterDef(def))?;
            }
            for field in final_fields {
                self.tx.send_required(field)?;
            }
            if let Some(done) = done {
                self.tx.send_required(Field::Samples(done.samples))?;
                overhead = Overhead {
                    spans_ms_per_tick: overhead.spans_ms_per_tick,
                    spans_share: overhead.spans_share,
                    mob_timing_ms_per_tick: overhead.mob_timing_ms_per_tick,
                    mob_timing_share: overhead.mob_timing_share,
                    timeline_stopped_t: overhead.timeline_stopped_t,
                    memory_snapshot_ns: overhead.memory_snapshot_ns,
                    ..done.overhead
                };
            }
            if samples_missing {
                let msg = warning(self.side, stop_t, WarningCode::SampleTableUnavailable);
                self.tx.send_required(msg)?;
            }
            self.tx.send_required(Field::Stop(Stop {
                side: self.side as i32,
                t: stop_t,
                reason: reason as i32,
                overhead: Some(overhead),
            }))?;
            Ok(())
        })();
        let Session {
            writer,
            tx,
            path,
            dir,
            dropped_required,
            gpu,
            ..
        } = self;
        drop(tx);
        let (deleted, samples_missing) = match writer {
            Some(writer) => {
                let (_, writer_samples_missing) = writer.finish_with_sample_status(sent)?;
                let deleted = match dir {
                    Some(dir) => files::retain(&dir, &path, files::KEEP_FILES, files::KEEP_BYTES)?,
                    None => Vec::new(),
                };
                (deleted, samples_missing || writer_samples_missing)
            }
            None => {
                sent?;
                (Vec::new(), samples_missing)
            }
        };
        Ok(Saved {
            path,
            deleted,
            samples_missing,
            dropped_required,
            gpu,
            reason,
        })
    }
}
