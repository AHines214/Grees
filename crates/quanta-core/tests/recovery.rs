use quanta_core::recovery::{validate, Record::*, Status};
#[test]
fn interrupted_tool_is_unknown() {
    let start = Started { max_steps: 2 };
    let intent = ToolIntent { step: 1 };
    let outcome = ToolOutcome { step: 1 };
    assert_eq!(validate(&[start]), Ok(Status::AwaitingDecision { next_step: 1 }));
    assert_eq!(validate(&[start, intent]), Ok(Status::IndeterminateTool { step: 1 }));
    assert_eq!(validate(&[start, intent, outcome]), Ok(Status::AwaitingDecision { next_step: 2 }));
    assert_eq!(validate(&[start, intent, outcome, Completed { step: 2 }]), Ok(Status::Terminal));
}
#[test]
fn budget_and_terminals() {
    let zero = Started { max_steps: 0 };
    assert_eq!(validate(&[zero]), Ok(Status::NeedsLimitRecord));
    assert_eq!(validate(&[zero, LimitReached { step: 0 }]), Ok(Status::Terminal));
    let one = Started { max_steps: 1 };
    assert_eq!(validate(&[one, Continued { step: 1 }]), Ok(Status::NeedsLimitRecord));
    assert_eq!(validate(&[one, Continued { step: 1 }, LimitReached { step: 1 }]), Ok(Status::Terminal));
    assert_eq!(validate(&[one, Failed { step: 1 }]), Ok(Status::Terminal));
}
#[test]
fn invalid_sequences_fail_closed() {
    let s = Started { max_steps: 2 };
    let invalid = vec![
        vec![],
        vec![Continued { step: 1 }],
        vec![s, s],
        vec![s, Continued { step: 2 }],
        vec![s, ToolOutcome { step: 1 }],
        vec![s, ToolIntent { step: 1 }, ToolOutcome { step: 2 }],
        vec![s, ToolIntent { step: 1 }, Completed { step: 1 }],
        vec![s, Completed { step: 1 }, Continued { step: 2 }],
        vec![s, LimitReached { step: 2 }],
        vec![Started { max_steps: 0 }, ToolIntent { step: 1 }],
    ];
    for records in invalid { assert!(validate(&records).is_err(), "{records:?}"); }
}
#[test]
fn shared_recovery_cases() {
    let cases = include_str!("recovery_cases.txt");
    assert_eq!(cases.lines().count(), 21);
    for line in cases.lines() {
        let (expected, input) = line.split_once('|').unwrap();
        let records: Vec<_> = input.split_whitespace().map(|token| {
            let (kind, number) = token.split_at(1);
            let step: u32 = number.parse().unwrap();
            match kind {
                "s" => Started { max_steps: step },
                "c" => Continued { step },
                "i" => ToolIntent { step },
                "o" => ToolOutcome { step },
                "d" => Completed { step },
                "f" => Failed { step },
                "l" => LimitReached { step },
                _ => panic!("bad fixture token"),
            }
        }).collect();
        let actual = match validate(&records) {
            Err(_) => "x".to_string(),
            Ok(Status::Terminal) => "t".to_string(),
            Ok(Status::NeedsLimitRecord) => "n".to_string(),
            Ok(Status::AwaitingDecision { next_step }) => format!("a{next_step}"),
            Ok(Status::IndeterminateTool { step }) => format!("i{step}"),
        };
        assert_eq!(actual, expected, "{line}");
    }
}
