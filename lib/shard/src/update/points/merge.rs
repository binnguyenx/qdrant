//! Merge upserts: overlay upserted points onto the points already stored.

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;

use ahash::AHashMap;
use common::types::DeferredBehavior;
use segment::common::operation_error::OperationResult;
use segment::data_types::vectors::DEFAULT_VECTOR_NAME;
use segment::types::{PointIdType, VectorNameBuf, WithPayload, WithVector};

use crate::operations::point_ops::{
    PointInsertOperationsInternal, PointStructPersisted, VectorPersisted, VectorStructPersisted,
};
use crate::retrieve::record_internal::RecordInternal;
use crate::retrieve::retrieve_blocking::retrieve_over;
use crate::segment_holder::SegmentHolder;

/// Rewrite every point of `points_op` that already exists into its merged form:
/// the stored point, overlaid with the upserted one.
///
/// - Vectors named in the upserted point replace the stored ones; other stored vectors are kept.
/// - Payload keys are merged into the stored payload with set-payload semantics
///   (top-level keys, `null` removes a key).
///
/// Points that don't exist are kept as given. Points are folded in request order, so a point
/// repeated within one request merges onto its earlier occurrence, not onto the stored state.
///
/// The result is a plain list of whole points, so a plain upsert of it replaces each stored
/// point with its merged form: no merge semantics reach the WAL.
pub(crate) fn merge_with_existing_points(
    segments: &SegmentHolder,
    points_op: PointInsertOperationsInternal,
) -> OperationResult<PointInsertOperationsInternal> {
    let points = points_op.into_point_vec();
    if points.is_empty() {
        return Ok(PointInsertOperationsInternal::PointsList(points));
    }

    let ids: Vec<PointIdType> = points.iter().map(|point| point.id).collect();
    let read_segments: Vec<_> = segments
        .non_appendable_then_appendable_segments()
        .map(|segment| segment.get_read_arc())
        .collect();
    let stored = retrieve_over(
        read_segments,
        &ids,
        &WithPayload::from(true),
        &WithVector::Bool(true),
        &AtomicBool::new(false),
        DeferredBehavior::WithDeferred,
    )?;

    // Current state per id, as of the points folded so far.
    let mut current: AHashMap<PointIdType, PointStructPersisted> = stored
        .into_iter()
        .map(|(id, record)| (id, stored_point(record)))
        .collect();

    let merged = points
        .into_iter()
        .map(|point| {
            let merged = match current.remove(&point.id) {
                Some(base) => merge_point(base, point),
                None => point,
            };
            current.insert(merged.id, merged.clone());
            merged
        })
        .collect();

    Ok(PointInsertOperationsInternal::PointsList(merged))
}

fn stored_point(record: RecordInternal) -> PointStructPersisted {
    let RecordInternal {
        id,
        payload,
        vector,
        shard_key: _,
        order_value: _,
    } = record;

    PointStructPersisted {
        id,
        vector: vector.map_or_else(
            || VectorStructPersisted::Named(HashMap::new()),
            VectorStructPersisted::from,
        ),
        payload,
    }
}

fn merge_point(base: PointStructPersisted, update: PointStructPersisted) -> PointStructPersisted {
    let PointStructPersisted {
        id,
        vector: base_vector,
        payload: base_payload,
    } = base;
    let PointStructPersisted {
        id: _,
        vector: update_vector,
        payload: update_payload,
    } = update;

    let mut vectors = into_named_vectors(base_vector);
    vectors.extend(into_named_vectors(update_vector));

    let mut payload = base_payload.unwrap_or_default();
    if let Some(update_payload) = &update_payload {
        payload.merge(update_payload);
    }

    PointStructPersisted {
        id,
        vector: VectorStructPersisted::Named(vectors),
        payload: Some(payload),
    }
}

/// The unnamed default vector is the vector named [`DEFAULT_VECTOR_NAME`].
fn into_named_vectors(vector: VectorStructPersisted) -> HashMap<VectorNameBuf, VectorPersisted> {
    match vector {
        VectorStructPersisted::Single(dense) => HashMap::from([(
            DEFAULT_VECTOR_NAME.to_owned(),
            VectorPersisted::Dense(dense),
        )]),
        VectorStructPersisted::MultiDense(multi) => HashMap::from([(
            DEFAULT_VECTOR_NAME.to_owned(),
            VectorPersisted::MultiDense(multi),
        )]),
        VectorStructPersisted::Named(named) => named,
    }
}

#[cfg(test)]
mod tests;
