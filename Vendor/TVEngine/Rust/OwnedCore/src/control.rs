use crate::ledger;
use crate::resource;
use crate::*;

/// Cleanup uses the same state transition for explicit Stop, poison and host failure.
fn stop(g: &mut ledger::Ledger, index: usize) -> Result<Vec<HostCommand>, CoreError> {
    g.reconcile_poison(index);
    let s = g.scope_mut(index);
    s.expire(clock_now_ns());
    s.revoked = true;
    s.cause.get_or_insert(CoreError::Revoked);
    if !s.attach_issued {
        s.host_detached = true;
        return Ok(vec![]);
    }
    if s.detach_issued {
        return Ok(vec![]);
    }
    let command = g.issue(index, HostCommandKind::DetachHost)?;
    g.scope_mut(index).detach_issued = true;
    Ok(vec![command])
}

pub(crate) fn advance(id: u64, event: ContractEvent, observed: u64) -> Result<AdvanceResult, CoreError> {
    let cleanup = matches!(&event, ContractEvent::Stop | ContractEvent::Acknowledge { .. });
    let mut g = ledger::lock(cleanup)?;
    if g.scope(g.index(id)?).media_session() { return Err(CoreError::Unsupported); }
    if matches!(&event, ContractEvent::Stop) {
        drop(g);
        crate::media::stop(id, None)?;
        g = ledger::lock(cleanup)?;
    }
    g.reap();
    let index = g.index(id)?;
    g.reconcile_poison(index);
    if let ContractEvent::Acknowledge { key, command_id, result } = event {
        return acknowledge(&mut g, index, key, command_id, result);
    }
    if matches!(&event, ContractEvent::Stop) {
        return Ok(AdvanceResult {
            disposition: AdvanceDisposition::Applied,
            commands: stop(&mut g, index)?,
        });
    }
    g.gate(index, observed)?;
    if g.scope(index).media.is_some() { return Err(CoreError::InvalidState); }
    g.scope_mut(index).smoke_used = true;
    let command = match event {
        ContractEvent::AttachHost => {
            if g.scope(index).attach_issued { return Err(CoreError::InvalidState); }
            let command = g.issue(index, HostCommandKind::AttachHost)?;
            g.scope_mut(index).attach_issued = true;
            command
        }
        ContractEvent::OfferContractBuffer { lease } => {
            let s = g.scope(index);
            if !s.attached { return Err(CoreError::InvalidState); }
            if s.pending.len() >= s.limits.max_commands as usize { return Err(CoreError::LedgerFull); }
            g.command_id_available()?;
            let (backing, offset, length) = g.handles.lease(lease)?;
            if backing.owner != id { return Err(CoreError::ForeignScope); }
            g.gate(index, observed)?;
            let host_lease = resource::insert_lease(&mut g, index, backing, offset, length)?;
            g.issue(index, HostCommandKind::ConsumeContractBuffer { lease: host_lease })?
        }
        ContractEvent::Stop | ContractEvent::Acknowledge { .. } => unreachable!(),
    };
    Ok(AdvanceResult { disposition: AdvanceDisposition::Applied, commands: vec![command] })
}

fn acknowledge(g: &mut ledger::Ledger, index: usize, key: ScopeKey, id: u64,
               result: HostResult) -> Result<AdvanceResult, CoreError> {
    let s = g.scope_mut(index);
    if key != s.key { return Err(CoreError::ForeignScope); }
    let prior = s.pending.iter().find(|p| p.id == id).and_then(|p| p.ack.as_ref())
        .or_else(|| s.finished.iter().find(|p| p.id == id).map(|p| &p.result));
    if let Some(prior) = prior {
        return if prior == &result {
            Ok(AdvanceResult { disposition: AdvanceDisposition::DuplicateIgnored, commands: vec![] })
        } else { Err(CoreError::AckConflict) };
    }
    s.expire(clock_now_ns());
    let late = s.revoked;
    let position = s.pending.iter().position(|p| p.id == id).ok_or(CoreError::StaleAck)?;
    let kind = s.pending[position].kind.clone();
    s.pending[position].ack = Some(result.clone());
    if result == HostResult::Done {
        match kind {
            HostCommandKind::AttachHost if !late => s.attached = true,
            HostCommandKind::DetachHost => {
                s.attached = false;
                s.host_detached = true;
            }
            _ => {}
        }
    } else if !late {
        s.cause.get_or_insert(CoreError::HostFailure);
        s.revoked = true;
    }
    let needs_cleanup = s.revoked;
    g.reap();
    let commands = if needs_cleanup { stop(g, index)? } else { vec![] };
    Ok(AdvanceResult {
        disposition: if late { AdvanceDisposition::LateCleanupOnly } else { AdvanceDisposition::Applied },
        commands,
    })
}
