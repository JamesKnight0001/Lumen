//! Builtin table: url, http, ws, sqlite and tensor.nd_*, and more of net.
use super::*;

pub(super) const TABLE: &[ModuleFn] = &[
    // ---- Wave L.2b: net extensions, url.*, http extensions, ws.*, sqlite.* ----
    ModuleFn {
        module: "net",
        name: "tcp_listen6",
        arity: 2,
        symbol: "lumen_net_tcp_listen6",
        eval: |a| {
            Ok(Value::Int(crate::stdlib_l2b::net_tcp_listen6(
                &str_arg(a, 0),
                int_of(arg(a, 1)?),
            )))
        },
    },
    ModuleFn {
        module: "net",
        name: "tcp_connect6",
        arity: 2,
        symbol: "lumen_net_tcp_connect6",
        eval: |a| {
            Ok(Value::Int(crate::stdlib_l2b::net_tcp_connect6(
                &str_arg(a, 0),
                int_of(arg(a, 1)?),
            )))
        },
    },
    ModuleFn {
        module: "net",
        name: "udp_bind6",
        arity: 2,
        symbol: "lumen_net_udp_bind6",
        eval: |a| {
            Ok(Value::Int(crate::stdlib_l2b::net_udp_bind6(
                &str_arg(a, 0),
                int_of(arg(a, 1)?),
            )))
        },
    },
    ModuleFn {
        module: "net",
        name: "dns_lookup",
        arity: 1,
        symbol: "lumen_net_dns_lookup",
        eval: |a| Ok(crate::stdlib_l2b::net_dns_lookup(&str_arg(a, 0))),
    },
    ModuleFn {
        module: "net",
        name: "unix_listen",
        arity: 1,
        symbol: "lumen_net_unix_listen",
        eval: |a| {
            Ok(Value::Int(crate::stdlib_l2b::net_unix_listen(&str_arg(
                a, 0,
            ))))
        },
    },
    ModuleFn {
        module: "net",
        name: "unix_connect",
        arity: 1,
        symbol: "lumen_net_unix_connect",
        eval: |a| {
            Ok(Value::Int(crate::stdlib_l2b::net_unix_connect(&str_arg(
                a, 0,
            ))))
        },
    },
    ModuleFn {
        module: "net",
        name: "poll_many",
        arity: 2,
        symbol: "lumen_net_poll_many",
        eval: |a| {
            Ok(crate::stdlib_l2b::net_poll_many(
                arg(a, 0)?,
                int_of(arg(a, 1)?),
            ))
        },
    },
    ModuleFn {
        module: "net",
        name: "tls_connect",
        arity: 2,
        symbol: "lumen_net_tls_connect",
        eval: |a| {
            Ok(Value::Int(crate::stdlib_l2b::net_tls_connect(
                &str_arg(a, 0),
                int_of(arg(a, 1)?),
            )))
        },
    },
    ModuleFn {
        module: "net",
        name: "tls_send",
        arity: 2,
        symbol: "lumen_net_tls_send",
        eval: |a| {
            Ok(Value::Int(crate::stdlib_l2b::net_tls_send(
                int_of(arg(a, 0)?),
                &data_arg(a, 1),
            )))
        },
    },
    ModuleFn {
        module: "net",
        name: "tls_recv",
        arity: 2,
        symbol: "lumen_net_tls_recv",
        eval: |a| {
            Ok(str_val(crate::stdlib_l2b::net_tls_recv(
                int_of(arg(a, 0)?),
                int_of(arg(a, 1)?),
            )))
        },
    },
    ModuleFn {
        module: "net",
        name: "tls_close",
        arity: 1,
        symbol: "lumen_net_tls_close",
        eval: |a| {
            crate::stdlib_l2b::net_tls_close(int_of(arg(a, 0)?));
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "url",
        name: "parse",
        arity: 1,
        symbol: "lumen_url_parse",
        eval: |a| Ok(crate::stdlib_l2b::url_parse(&byte_chars_arg(a, 0), chars_val)),
    },
    ModuleFn {
        module: "url",
        name: "build",
        arity: 1,
        symbol: "lumen_url_build",
        eval: |a| crate::stdlib_l2b::url_build(arg(a, 0)?),
    },
    ModuleFn {
        module: "url",
        name: "encode",
        arity: 1,
        symbol: "lumen_url_encode",
        eval: |a| Ok(str_val(crate::http::url_encode(&str_arg(a, 0)))),
    },
    ModuleFn {
        module: "url",
        name: "decode",
        arity: 1,
        symbol: "lumen_url_decode",
        eval: |a| Ok(str_val(crate::http::url_decode(&data_arg(a, 0)))),
    },
    ModuleFn {
        module: "url",
        name: "query_parse",
        arity: 1,
        symbol: "lumen_url_query_parse",
        eval: |a| Ok(crate::stdlib_l2b::url_query_parse(&data_arg(a, 0))),
    },
    ModuleFn {
        module: "url",
        name: "query_build",
        arity: 1,
        symbol: "lumen_url_query_build",
        eval: |a| crate::stdlib_l2b::url_query_build(arg(a, 0)?),
    },
    ModuleFn {
        module: "http",
        name: "request_ex",
        arity: 5,
        symbol: "lumen_http_request_ex",
        eval: |a| crate::stdlib_l2b::http_request_ex(a),
    },
    ModuleFn {
        module: "http",
        name: "server_listen",
        arity: 2,
        symbol: "lumen_http_server_listen",
        eval: |a| crate::stdlib_l2b::http_server_listen(a),
    },
    ModuleFn {
        module: "http",
        name: "server_accept",
        arity: 1,
        symbol: "lumen_http_server_accept",
        eval: |a| Ok(crate::stdlib_l2b::http_server_accept(int_of(arg(a, 0)?))),
    },
    ModuleFn {
        module: "http",
        name: "server_next",
        arity: 1,
        symbol: "lumen_http_server_next",
        eval: |a| Ok(crate::stdlib_l2b::http_server_next(int_of(arg(a, 0)?))),
    },
    ModuleFn {
        module: "http",
        name: "server_respond",
        arity: 4,
        symbol: "lumen_http_server_respond",
        eval: |a| crate::stdlib_l2b::http_server_respond(a),
    },
    ModuleFn {
        module: "http",
        name: "server_close",
        arity: 1,
        symbol: "lumen_http_server_close",
        eval: |a| {
            crate::stdlib_l2b::http_server_close(int_of(arg(a, 0)?));
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "ws",
        name: "connect",
        arity: 1,
        symbol: "lumen_ws_connect",
        eval: |a| Ok(Value::Int(crate::stdlib_l2b::ws_connect(&str_arg(a, 0)))),
    },
    ModuleFn {
        module: "ws",
        name: "accept",
        arity: 1,
        symbol: "lumen_ws_accept",
        eval: |a| Ok(Value::Int(crate::stdlib_l2b::ws_accept(int_of(arg(a, 0)?)))),
    },
    ModuleFn {
        module: "ws",
        name: "send_text",
        arity: 2,
        symbol: "lumen_ws_send_text",
        eval: |a| {
            Ok(Value::Bool(crate::stdlib_l2b::ws_send_text(
                int_of(arg(a, 0)?),
                &str_arg(a, 1),
            )))
        },
    },
    ModuleFn {
        module: "ws",
        name: "send_binary",
        arity: 2,
        symbol: "lumen_ws_send_binary",
        eval: |a| {
            Ok(Value::Bool(crate::stdlib_l2b::ws_send_binary(
                int_of(arg(a, 0)?),
                &val_bytes(arg(a, 1)?, "ws.send_binary")?,
            )))
        },
    },
    ModuleFn {
        module: "ws",
        name: "recv",
        arity: 1,
        symbol: "lumen_ws_recv",
        eval: |a| Ok(crate::stdlib_l2b::ws_recv(int_of(arg(a, 0)?))),
    },
    ModuleFn {
        module: "ws",
        name: "close",
        arity: 1,
        symbol: "lumen_ws_close",
        eval: |a| {
            crate::stdlib_l2b::ws_close(int_of(arg(a, 0)?));
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "sqlite",
        name: "available",
        arity: 0,
        symbol: "lumen_sqlite_available",
        eval: |_| Ok(Value::Bool(crate::stdlib_l2b::sqlite_available())),
    },
    ModuleFn {
        module: "sqlite",
        name: "open",
        arity: 1,
        symbol: "lumen_sqlite_open",
        eval: |a| Ok(Value::Int(crate::stdlib_l2b::sqlite_open(&str_arg(a, 0)))),
    },
    ModuleFn {
        module: "sqlite",
        name: "exec",
        arity: 2,
        symbol: "lumen_sqlite_exec",
        eval: |a| {
            Ok(Value::Bool(crate::stdlib_l2b::sqlite_exec(
                int_of(arg(a, 0)?),
                &str_arg(a, 1),
            )))
        },
    },
    ModuleFn {
        module: "sqlite",
        name: "query",
        arity: 2,
        symbol: "lumen_sqlite_query",
        eval: |a| crate::stdlib_l2b::sqlite_query(int_of(arg(a, 0)?), &str_arg(a, 1)),
    },
    ModuleFn {
        module: "sqlite",
        name: "query_params",
        arity: 3,
        symbol: "lumen_sqlite_query_params",
        eval: |a| {
            crate::stdlib_l2b::sqlite_query_params(int_of(arg(a, 0)?), &str_arg(a, 1), arg(a, 2)?)
        },
    },
    ModuleFn {
        module: "sqlite",
        name: "exec_params",
        arity: 3,
        symbol: "lumen_sqlite_exec_params",
        eval: |a| {
            Ok(Value::Bool(crate::stdlib_l2b::sqlite_exec_params(
                int_of(arg(a, 0)?),
                &str_arg(a, 1),
                arg(a, 2)?,
            )))
        },
    },
    ModuleFn {
        module: "sqlite",
        name: "error",
        arity: 1,
        symbol: "lumen_sqlite_error",
        eval: |a| Ok(str_val(crate::stdlib_l2b::sqlite_error(int_of(arg(a, 0)?)))),
    },
    ModuleFn {
        module: "sqlite",
        name: "close",
        arity: 1,
        symbol: "lumen_sqlite_close",
        eval: |a| {
            crate::stdlib_l2b::sqlite_close(int_of(arg(a, 0)?));
            Ok(Value::Nil)
        },
    },
    // ---- Wave L.2c: tensor.nd_* multi-dtype N-D autograd engine ----
    ModuleFn {
        module: "tensor",
        name: "nd_zeros",
        arity: 2,
        symbol: "lumen_tensor_nd_zeros",
        eval: |a| crate::tensor_nd::nd_zeros(a),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_ones",
        arity: 2,
        symbol: "lumen_tensor_nd_ones",
        eval: |a| crate::tensor_nd::nd_ones(a),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_from_list",
        arity: 3,
        symbol: "lumen_tensor_nd_from_list",
        eval: |a| crate::tensor_nd::nd_from_list(a),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_shape",
        arity: 1,
        symbol: "lumen_tensor_nd_shape",
        eval: |a| crate::tensor_nd::nd_shape(int_of(arg(a, 0)?)),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_ndim",
        arity: 1,
        symbol: "lumen_tensor_nd_ndim",
        eval: |a| crate::tensor_nd::nd_ndim(int_of(arg(a, 0)?)),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_dtype",
        arity: 1,
        symbol: "lumen_tensor_nd_dtype",
        eval: |a| crate::tensor_nd::nd_dtype(int_of(arg(a, 0)?)),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_numel",
        arity: 1,
        symbol: "lumen_tensor_nd_numel",
        eval: |a| crate::tensor_nd::nd_numel(int_of(arg(a, 0)?)),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_to_list",
        arity: 1,
        symbol: "lumen_tensor_nd_to_list",
        eval: |a| crate::tensor_nd::nd_to_list(int_of(arg(a, 0)?)),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_free",
        arity: 1,
        symbol: "lumen_tensor_nd_free",
        eval: |a| Ok(crate::tensor_nd::nd_free(int_of(arg(a, 0)?))),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_reshape",
        arity: 2,
        symbol: "lumen_tensor_nd_reshape",
        eval: |a| crate::tensor_nd::nd_reshape(a),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_transpose",
        arity: 2,
        symbol: "lumen_tensor_nd_transpose",
        eval: |a| crate::tensor_nd::nd_transpose(a),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_slice",
        arity: 4,
        symbol: "lumen_tensor_nd_slice",
        eval: |a| crate::tensor_nd::nd_slice(a),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_cast",
        arity: 2,
        symbol: "lumen_tensor_nd_cast",
        eval: |a| crate::tensor_nd::nd_cast(a),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_add",
        arity: 2,
        symbol: "lumen_tensor_nd_add",
        eval: |a| crate::tensor_nd::nd_binop(0, a),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_sub",
        arity: 2,
        symbol: "lumen_tensor_nd_sub",
        eval: |a| crate::tensor_nd::nd_binop(1, a),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_mul",
        arity: 2,
        symbol: "lumen_tensor_nd_mul",
        eval: |a| crate::tensor_nd::nd_binop(2, a),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_div",
        arity: 2,
        symbol: "lumen_tensor_nd_div",
        eval: |a| crate::tensor_nd::nd_binop(3, a),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_exp",
        arity: 1,
        symbol: "lumen_tensor_nd_exp",
        eval: |a| crate::tensor_nd::nd_unary(0, int_of(arg(a, 0)?)),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_log",
        arity: 1,
        symbol: "lumen_tensor_nd_log",
        eval: |a| crate::tensor_nd::nd_unary(1, int_of(arg(a, 0)?)),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_relu",
        arity: 1,
        symbol: "lumen_tensor_nd_relu",
        eval: |a| crate::tensor_nd::nd_unary(2, int_of(arg(a, 0)?)),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_softmax",
        arity: 1,
        symbol: "lumen_tensor_nd_softmax",
        eval: |a| crate::tensor_nd::nd_unary(3, int_of(arg(a, 0)?)),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_sum",
        arity: 1,
        symbol: "lumen_tensor_nd_sum",
        eval: |a| crate::tensor_nd::nd_reduce(false, int_of(arg(a, 0)?)),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_mean",
        arity: 1,
        symbol: "lumen_tensor_nd_mean",
        eval: |a| crate::tensor_nd::nd_reduce(true, int_of(arg(a, 0)?)),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_matmul",
        arity: 2,
        symbol: "lumen_tensor_nd_matmul",
        eval: |a| crate::tensor_nd::nd_matmul(a),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_set_requires_grad",
        arity: 2,
        symbol: "lumen_tensor_nd_set_requires_grad",
        eval: |a| {
            crate::tensor_nd::nd_set_requires_grad(
                int_of(arg(a, 0)?),
                matches!(arg(a, 1)?, Value::Bool(true)) || int_of(arg(a, 1)?) != 0,
            )
        },
    },
    ModuleFn {
        module: "tensor",
        name: "nd_requires_grad",
        arity: 1,
        symbol: "lumen_tensor_nd_requires_grad",
        eval: |a| crate::tensor_nd::nd_requires_grad(int_of(arg(a, 0)?)),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_backward",
        arity: 1,
        symbol: "lumen_tensor_nd_backward",
        eval: |a| crate::tensor_nd::nd_backward(int_of(arg(a, 0)?)),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_grad",
        arity: 1,
        symbol: "lumen_tensor_nd_grad",
        eval: |a| crate::tensor_nd::nd_grad(int_of(arg(a, 0)?)),
    },
    ModuleFn {
        module: "tensor",
        name: "nd_zero_grad",
        arity: 1,
        symbol: "lumen_tensor_nd_zero_grad",
        eval: |a| crate::tensor_nd::nd_zero_grad(int_of(arg(a, 0)?)),
    },
];
