use std::collections::HashMap;
use std::sync::atomic::AtomicBool;

use common::ambient;
use common::types::DeferredBehavior;
use segment::payload_json;
use segment::segment_constructor::simple_segment_constructor::{
    VECTOR1_NAME, VECTOR2_NAME, build_segment_with_two_named_vecs,
};
use segment::types::{Distance, Filter, Payload, PointIdType, WithPayload, WithVector};
use tempfile::Builder;

use super::stored_point;
use crate::operations::CollectionUpdateOperations;
use crate::operations::point_ops::{
    ConditionalInsertOperationInternal, PointInsertOperationsInternal, PointOperations,
    PointStructPersisted, UpdateMode, UpsertWriteMode, VectorPersisted, VectorStructPersisted,
};
use crate::resolve::resolve_operation;
use crate::retrieve::retrieve_blocking::retrieve_over;
use crate::segment_holder::SegmentHolder;
use crate::update::process_point_operation;

const V1: [f32; 4] = [1.0, 0.0, 0.0, 0.0];
const V1_NEW: [f32; 4] = [0.0, 0.0, 1.0, 0.0];
const V2: [f32; 2] = [0.0, 1.0];
const V2_NEW: [f32; 2] = [1.0, 0.0];

fn named(vectors: &[(&str, &[f32])]) -> VectorStructPersisted {
    VectorStructPersisted::Named(
        vectors
            .iter()
            .map(|(name, vector)| ((*name).to_owned(), VectorPersisted::Dense(vector.to_vec())))
            .collect(),
    )
}

fn point(id: u64, vector: VectorStructPersisted, payload: Option<Payload>) -> PointStructPersisted {
    PointStructPersisted {
        id: id.into(),
        vector,
        payload,
    }
}

/// A holder with point 1 = { vector1: V1, vector2: V2, payload {color: red, size: 1} }.
fn holder(path: &std::path::Path) -> SegmentHolder {
    let mut holder = SegmentHolder::default();
    holder.add_new(build_segment_with_two_named_vecs(path, 4, 2, Distance::Dot).unwrap());
    upsert(
        &holder,
        1,
        PointOperations::UpsertPoints(PointInsertOperationsInternal::PointsList(vec![point(
            1,
            named(&[(VECTOR1_NAME, &V1), (VECTOR2_NAME, &V2)]),
            Some(payload_json! {"color": "red", "size": 1}),
        )])),
    );
    holder
}

fn upsert(holder: &SegmentHolder, op_num: u64, operation: PointOperations) {
    process_point_operation(holder, op_num, operation, None).unwrap();
}

fn conditional(
    points: Vec<PointStructPersisted>,
    update_mode: Option<UpdateMode>,
    write_mode: Option<UpsertWriteMode>,
) -> PointOperations {
    PointOperations::UpsertPointsConditional(ConditionalInsertOperationInternal {
        points_op: PointInsertOperationsInternal::PointsList(points),
        condition: Filter::default(),
        update_mode,
        write_mode,
    })
}

fn merge(points: Vec<PointStructPersisted>) -> PointOperations {
    conditional(points, None, Some(UpsertWriteMode::Merge))
}

fn read(holder: &SegmentHolder, id: u64) -> Option<PointStructPersisted> {
    let id = PointIdType::from(id);
    let segments = holder
        .non_appendable_then_appendable_segments()
        .map(|segment| segment.get_read_arc())
        .collect();
    let mut records = retrieve_over(
        segments,
        &[id],
        &WithPayload::from(true),
        &WithVector::Bool(true),
        &AtomicBool::new(false),
        DeferredBehavior::WithDeferred,
    )
    .unwrap();
    records.remove(&id).map(stored_point)
}

fn vectors_of(point: &PointStructPersisted) -> HashMap<String, Vec<f32>> {
    let VectorStructPersisted::Named(vectors) = &point.vector else {
        panic!("expected named vectors, got {:?}", point.vector);
    };
    vectors
        .iter()
        .map(|(name, vector)| match vector {
            VectorPersisted::Dense(dense) => (name.clone(), dense.clone()),
            VectorPersisted::Sparse(_) | VectorPersisted::MultiDense(_) => {
                panic!("expected dense vector {name}")
            }
        })
        .collect()
}

fn expected_vectors(vectors: &[(&str, &[f32])]) -> HashMap<String, Vec<f32>> {
    vectors
        .iter()
        .map(|(name, vector)| ((*name).to_owned(), vector.to_vec()))
        .collect()
}

#[test]
fn merge_keeps_unmentioned_vectors_and_payload_keys() {
    let dir = Builder::new().prefix("segment_dir").tempdir().unwrap();
    let _scope = ambient::test_guard();
    let holder = holder(dir.path());

    upsert(
        &holder,
        2,
        merge(vec![point(
            1,
            named(&[(VECTOR2_NAME, &V2_NEW)]),
            Some(payload_json! {"shape": "circle", "size": 2}),
        )]),
    );

    let stored = read(&holder, 1).unwrap();
    assert_eq!(
        vectors_of(&stored),
        expected_vectors(&[(VECTOR1_NAME, &V1), (VECTOR2_NAME, &V2_NEW)]),
    );
    assert_eq!(
        stored.payload,
        Some(payload_json! {"color": "red", "size": 2, "shape": "circle"}),
    );
}

#[test]
fn merge_null_payload_value_removes_key() {
    let dir = Builder::new().prefix("segment_dir").tempdir().unwrap();
    let _scope = ambient::test_guard();
    let holder = holder(dir.path());

    upsert(
        &holder,
        2,
        merge(vec![point(
            1,
            named(&[]),
            Some(payload_json! {"color": serde_json::Value::Null}),
        )]),
    );

    let stored = read(&holder, 1).unwrap();
    assert_eq!(stored.payload, Some(payload_json! {"size": 1}));
    assert_eq!(
        vectors_of(&stored),
        expected_vectors(&[(VECTOR1_NAME, &V1), (VECTOR2_NAME, &V2)]),
    );
}

#[test]
fn merge_inserts_new_points_as_given() {
    let dir = Builder::new().prefix("segment_dir").tempdir().unwrap();
    let _scope = ambient::test_guard();
    let holder = holder(dir.path());

    upsert(
        &holder,
        2,
        merge(vec![point(
            7,
            named(&[(VECTOR1_NAME, &V1_NEW)]),
            Some(payload_json! {"color": "green"}),
        )]),
    );

    let stored = read(&holder, 7).unwrap();
    assert_eq!(
        vectors_of(&stored),
        expected_vectors(&[(VECTOR1_NAME, &V1_NEW)])
    );
    assert_eq!(stored.payload, Some(payload_json! {"color": "green"}));
}

#[test]
fn merge_folds_repeated_ids_in_request_order() {
    let dir = Builder::new().prefix("segment_dir").tempdir().unwrap();
    let _scope = ambient::test_guard();
    let holder = holder(dir.path());

    upsert(
        &holder,
        2,
        merge(vec![
            point(
                1,
                named(&[(VECTOR1_NAME, &V1_NEW)]),
                Some(payload_json! {"shape": "circle"}),
            ),
            point(
                1,
                named(&[(VECTOR2_NAME, &V2_NEW)]),
                Some(payload_json! {"weight": 3}),
            ),
        ]),
    );

    let stored = read(&holder, 1).unwrap();
    assert_eq!(
        vectors_of(&stored),
        expected_vectors(&[(VECTOR1_NAME, &V1_NEW), (VECTOR2_NAME, &V2_NEW)]),
    );
    assert_eq!(
        stored.payload,
        Some(payload_json! {"color": "red", "size": 1, "shape": "circle", "weight": 3}),
    );
}

#[test]
fn default_write_mode_still_replaces() {
    let dir = Builder::new().prefix("segment_dir").tempdir().unwrap();
    let _scope = ambient::test_guard();
    let holder = holder(dir.path());

    upsert(
        &holder,
        2,
        conditional(
            vec![point(
                1,
                named(&[(VECTOR2_NAME, &V2_NEW)]),
                Some(payload_json! {"shape": "circle"}),
            )],
            Some(UpdateMode::UpdateOnly),
            None,
        ),
    );

    let stored = read(&holder, 1).unwrap();
    assert_eq!(
        vectors_of(&stored),
        expected_vectors(&[(VECTOR2_NAME, &V2_NEW)])
    );
    assert_eq!(stored.payload, Some(payload_json! {"shape": "circle"}));
}

#[test]
fn update_only_merge_does_not_insert() {
    let dir = Builder::new().prefix("segment_dir").tempdir().unwrap();
    let _scope = ambient::test_guard();
    let holder = holder(dir.path());

    upsert(
        &holder,
        2,
        conditional(
            vec![
                point(1, named(&[]), Some(payload_json! {"shape": "circle"})),
                point(7, named(&[(VECTOR1_NAME, &V1_NEW)]), None),
            ],
            Some(UpdateMode::UpdateOnly),
            Some(UpsertWriteMode::Merge),
        ),
    );

    assert!(read(&holder, 7).is_none());
    let stored = read(&holder, 1).unwrap();
    assert_eq!(
        stored.payload,
        Some(payload_json! {"color": "red", "size": 1, "shape": "circle"}),
    );
}

#[test]
fn resolved_merge_is_a_plain_upsert_with_the_same_result() {
    let dir = Builder::new().prefix("segment_dir").tempdir().unwrap();
    let _scope = ambient::test_guard();
    let holder = holder(dir.path());
    let twin_holder = self::holder(dir.path());

    let operation = merge(vec![
        point(
            1,
            named(&[(VECTOR2_NAME, &V2_NEW)]),
            Some(payload_json! {"shape": "circle"}),
        ),
        point(7, named(&[(VECTOR1_NAME, &V1_NEW)]), None),
    ]);

    let resolved = resolve_operation(
        &holder,
        CollectionUpdateOperations::PointOperation(operation.clone()),
    )
    .unwrap();
    let CollectionUpdateOperations::PointOperation(resolved @ PointOperations::UpsertPoints(_)) =
        resolved
    else {
        panic!("a merge must resolve to a plain upsert, got {resolved:?}");
    };

    // The resolved (WAL) form and the unresolved apply path write the same points.
    upsert(&holder, 2, resolved);
    upsert(&twin_holder, 2, operation);

    for id in [1, 7] {
        let resolved_point = read(&holder, id).unwrap();
        let applied_point = read(&twin_holder, id).unwrap();
        assert_eq!(vectors_of(&resolved_point), vectors_of(&applied_point));
        assert_eq!(resolved_point.payload, applied_point.payload);
    }
    assert_eq!(
        vectors_of(&read(&holder, 1).unwrap()),
        expected_vectors(&[(VECTOR1_NAME, &V1), (VECTOR2_NAME, &V2_NEW)]),
    );
}
