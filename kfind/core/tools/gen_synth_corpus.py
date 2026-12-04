"""합성 본문 말뭉치 만들기(MONGSPLIT1, docs/GOALS.md 재현용). 실제 문서 없음, 결정적 난수.

출력: `문서번호<TAB>위계<TAB>문장` 줄(kc1_bench 형식). 문서마다 문장 8개(제목 0, 장 1, □ 4, ○ 5, 본문 8 …).

    python gen_synth_corpus.py <출력.tsv> [문서 수=30000]
"""
import random
import sys

WORDS = (
    "예산 집행 계획 공영주차장 확충 마을버스 노선 개편 주민참여 기본계획 추진 배경 현황 점검 결과 보고 회의 "
    "협의 지침 공문 회신 사업비 추경 반영 대상지 선정 의견 수렴 일정 단계별 재원 확보 평가 지표 합동평가 대응 "
    "행정안전부 기획재정부 국토교통부 문화축제 소하천 정비 청년 정책 복지 지원 교육 안전 점검표 위원회 심의"
).split()
LEVELS = [0, 1, 4, 5, 6, 8, 8, 8]


def main() -> None:
    out = sys.argv[1]
    n = int(sys.argv[2]) if len(sys.argv) > 2 else 30000
    rnd = random.Random(20261204)
    with open(out, "w", encoding="utf-8", newline="\n") as f:
        for doc in range(1, n + 1):
            for lv in LEVELS:
                k = rnd.randint(3, 9)
                words = [rnd.choice(WORDS) for _ in range(k)]
                f.write(f"{doc}\t{lv}\t{' '.join(words)} {doc % 997}번.\n")


if __name__ == "__main__":
    main()
