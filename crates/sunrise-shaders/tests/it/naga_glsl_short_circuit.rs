//! GLSL `&&` and `||` short-circuit (GLSL 4.60 section 5.9): the right operand evaluates its
//! side effects only when the left operand does not decide the result, while a side-effect-free
//! right operand stays a plain `Binary` expression. `^^` does not short-circuit.

fn parse(main_body: &str) -> naga::Module {
    let source = format!(
        "#version 450\nlayout(local_size_x = 1) in;\n\
         layout(std140, binding = 0) uniform Control {{ uint gate; }};\n\
         layout(std430, binding = 1) buffer Probe {{ uint calls; uint bits; }};\n\
         bool touch() {{ atomicAdd(calls, 1u); return true; }}\n\
         void main() {{\n{main_body}\n}}\n"
    );
    let module = naga::front::glsl::Frontend::default()
        .parse(
            &naga::front::glsl::Options::from(naga::ShaderStage::Compute),
            &source,
        )
        .unwrap_or_else(|e| panic!("{source}\n{e:?}"));
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap_or_else(|e| panic!("{source}\n{e:?}"));
    module
}

fn fn_handle(module: &naga::Module, name: &str) -> naga::Handle<naga::Function> {
    module
        .functions
        .iter()
        .find_map(|(handle, func)| (func.name.as_deref() == Some(name)).then_some(handle))
        .unwrap_or_else(|| panic!("missing function `{name}`"))
}

fn calls_outside_if(block: &naga::Block, target: naga::Handle<naga::Function>) -> usize {
    block
        .iter()
        .map(|stmt| match stmt {
            naga::Statement::Call { function, .. } if *function == target => 1,
            naga::Statement::Block(b) => calls_outside_if(b, target),
            naga::Statement::Loop {
                body, continuing, ..
            } => calls_outside_if(body, target) + calls_outside_if(continuing, target),
            naga::Statement::Switch { cases, .. } => cases
                .iter()
                .map(|c| calls_outside_if(&c.body, target))
                .sum(),
            _ => 0,
        })
        .sum()
}

fn calls_anywhere(block: &naga::Block, target: naga::Handle<naga::Function>) -> usize {
    block
        .iter()
        .map(|stmt| match stmt {
            naga::Statement::Call { function, .. } if *function == target => 1,
            naga::Statement::Block(b) => calls_anywhere(b, target),
            naga::Statement::If { accept, reject, .. } => {
                calls_anywhere(accept, target) + calls_anywhere(reject, target)
            }
            naga::Statement::Loop {
                body, continuing, ..
            } => calls_anywhere(body, target) + calls_anywhere(continuing, target),
            naga::Statement::Switch { cases, .. } => {
                cases.iter().map(|c| calls_anywhere(&c.body, target)).sum()
            }
            _ => 0,
        })
        .sum()
}

fn calls_inside_if(block: &naga::Block, target: naga::Handle<naga::Function>) -> usize {
    block
        .iter()
        .map(|stmt| match stmt {
            naga::Statement::If { accept, reject, .. } => {
                calls_anywhere(accept, target) + calls_anywhere(reject, target)
            }
            naga::Statement::Block(b) => calls_inside_if(b, target),
            naga::Statement::Loop {
                body, continuing, ..
            } => calls_inside_if(body, target) + calls_inside_if(continuing, target),
            naga::Statement::Switch { cases, .. } => {
                cases.iter().map(|c| calls_inside_if(&c.body, target)).sum()
            }
            _ => 0,
        })
        .sum()
}

fn find_if_holding_call(
    block: &naga::Block,
    target: naga::Handle<naga::Function>,
) -> Option<(&naga::Block, &naga::Block)> {
    for stmt in block {
        match stmt {
            naga::Statement::If { accept, reject, .. }
                if calls_anywhere(accept, target) + calls_anywhere(reject, target) > 0 =>
            {
                return Some((accept, reject));
            }
            naga::Statement::Block(b) => {
                if let Some(found) = find_if_holding_call(b, target) {
                    return Some(found);
                }
            }
            naga::Statement::Loop {
                body, continuing, ..
            } => {
                if let Some(found) = find_if_holding_call(body, target)
                    .or_else(|| find_if_holding_call(continuing, target))
                {
                    return Some(found);
                }
            }
            naga::Statement::Switch { cases, .. } => {
                for c in cases {
                    if let Some(found) = find_if_holding_call(&c.body, target) {
                        return Some(found);
                    }
                }
            }
            _ => {}
        }
    }
    None
}

fn has_if(block: &naga::Block) -> bool {
    block.iter().any(|stmt| match stmt {
        naga::Statement::If { .. } => true,
        naga::Statement::Block(b) => has_if(b),
        naga::Statement::Loop {
            body, continuing, ..
        } => has_if(body) || has_if(continuing),
        naga::Statement::Switch { cases, .. } => cases.iter().any(|c| has_if(&c.body)),
        _ => false,
    })
}

fn has_store_to_local(block: &naga::Block, func: &naga::Function, name: &str) -> bool {
    block.iter().any(|stmt| match stmt {
        naga::Statement::Store { pointer, .. } => matches!(
            func.expressions[*pointer],
            naga::Expression::LocalVariable(local)
                if func.local_variables[local].name.as_deref() == Some(name)
        ),
        naga::Statement::Block(b) => has_store_to_local(b, func, name),
        naga::Statement::If { accept, reject, .. } => {
            has_store_to_local(accept, func, name) || has_store_to_local(reject, func, name)
        }
        naga::Statement::Loop {
            body, continuing, ..
        } => has_store_to_local(body, func, name) || has_store_to_local(continuing, func, name),
        naga::Statement::Switch { cases, .. } => cases
            .iter()
            .any(|c| has_store_to_local(&c.body, func, name)),
        _ => false,
    })
}

#[test]
fn and_right_call_is_inside_an_if() {
    let module = parse("bool a = gate != 0u && touch(); bits = a ? 1u : 0u;");
    let touch = fn_handle(&module, "touch");
    let main = &module.functions[fn_handle(&module, "main")];
    assert_eq!(calls_outside_if(&main.body, touch), 0);
    assert_eq!(calls_inside_if(&main.body, touch), 1);
    let (accept, reject) =
        find_if_holding_call(&main.body, touch).expect("expected Statement::If guarding touch()");
    assert!(reject.is_empty());
    assert_eq!(calls_anywhere(accept, touch), 1);
}

#[test]
fn or_right_call_is_inside_an_if() {
    let module = parse("bool b = gate == 0u || touch(); bits = b ? 2u : 0u;");
    let touch = fn_handle(&module, "touch");
    let main = &module.functions[fn_handle(&module, "main")];
    assert_eq!(calls_outside_if(&main.body, touch), 0);
    assert_eq!(calls_inside_if(&main.body, touch), 1);
    let (accept, reject) =
        find_if_holding_call(&main.body, touch).expect("expected Statement::If guarding touch()");
    assert!(accept.is_empty());
    assert_eq!(calls_anywhere(reject, touch), 1);
}

#[test]
fn right_assignment_is_guarded() {
    let module = parse("uint i = 0u; bool c = gate != 0u && (i++ == 0u); bits = i;");
    let main = &module.functions[fn_handle(&module, "main")];
    assert!(
        main.body.iter().any(|stmt| matches!(
            stmt,
            naga::Statement::If { accept, reject, .. }
                if reject.is_empty() && has_store_to_local(accept, main, "i")
        )),
        "expected Statement::If with a Store to `i` in accept"
    );
}

#[test]
fn pure_right_operand_stays_a_binary() {
    let module = parse("bool d = gate != 0u && gate < 5u; bits = uint(d);");
    let main = &module.functions[fn_handle(&module, "main")];
    assert!(!has_if(&main.body));
    assert!(main.expressions.iter().any(|(_, expr)| matches!(
        expr,
        naga::Expression::Binary {
            op: naga::BinaryOperator::LogicalAnd,
            ..
        }
    )));
}

#[test]
fn xor_is_unchanged() {
    let module = parse("bool e = (gate != 0u) ^^ touch(); bits = e ? 1u : 0u;");
    let touch = fn_handle(&module, "touch");
    let main = &module.functions[fn_handle(&module, "main")];
    assert_eq!(calls_outside_if(&main.body, touch), 1);
    assert_eq!(calls_inside_if(&main.body, touch), 0);
}
