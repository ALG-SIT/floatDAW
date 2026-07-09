"""Generate the tiny ONNX embedding fixture used by ml-worker tests."""

from pathlib import Path

import onnx
from onnx import TensorProto, helper


def main() -> None:
    fixture_dir = Path(__file__).resolve().parent
    model_path = fixture_dir / "tiny_embedding.onnx"

    input_tensor = helper.make_tensor_value_info("audio", TensorProto.FLOAT, [1, 8])
    output_tensor = helper.make_tensor_value_info("embedding", TensorProto.FLOAT, [1, 4])
    weights = helper.make_tensor(
        "weights",
        TensorProto.FLOAT,
        [8, 4],
        [
            0.125,
            0.25,
            0.0,
            1.0,
            0.125,
            0.25,
            0.0,
            -1.0,
            0.125,
            0.25,
            0.0,
            1.0,
            0.125,
            0.25,
            0.0,
            -1.0,
            0.125,
            0.0,
            0.25,
            1.0,
            0.125,
            0.0,
            0.25,
            -1.0,
            0.125,
            0.0,
            0.25,
            1.0,
            0.125,
            0.0,
            0.25,
            -1.0,
        ],
    )
    bias = helper.make_tensor("bias", TensorProto.FLOAT, [4], [0.0, 1.0, 2.0, 3.0])
    graph = helper.make_graph(
        [
            helper.make_node("MatMul", ["audio", "weights"], ["projected"]),
            helper.make_node("Add", ["projected", "bias"], ["embedding"]),
        ],
        "tiny_embedding_fixture",
        [input_tensor],
        [output_tensor],
        [weights, bias],
    )
    model = helper.make_model(
        graph,
        producer_name="float-ml-task-0027",
        opset_imports=[helper.make_operatorsetid("", 13)],
    )
    model.ir_version = 10
    onnx.checker.check_model(model)
    onnx.save(model, model_path)


if __name__ == "__main__":
    main()
