import { useId, type Ref } from "react";
import { SCARVES, SCENE_MILESTONES, type Companion } from "@/lib/companion";
import type { CometMood } from "@/lib/comet-behavior";
import "./comet-cat.css";

type Props = Pick<Companion, "scarf" | "accessory"> & {
  sceneDays?: number;
  mood?: CometMood;
  animated?: boolean;
  reducedMotion?: boolean;
  className?: string;
  ref?: Ref<SVGSVGElement>;
};

/** The small launcher and the illustrated report use the same cat. Keep SVG refs local to each instance. */
export function CometCat({ scarf, accessory, sceneDays, mood = "awake", animated = false, reducedMotion = false, className, ref }: Props) {
  const id = useId();
  const scene = sceneDays !== undefined;
  const [trees, cabin, stars] = SCENE_MILESTONES;
  return (
    <svg ref={ref} xmlns="http://www.w3.org/2000/svg" aria-hidden="true" data-mood={mood}
      className={[className, animated ? "comet-character" : "", reducedMotion ? "comet-motion-reduced" : ""].filter(Boolean).join(" ")}
      viewBox={scene ? "0 0 288 210" : "46 0 193 201"}>
      <defs>
        <linearGradient id={`${id}-hill`}><stop stopColor="var(--peak)" stopOpacity="0"/><stop offset=".44" stopColor="var(--peak)"/></linearGradient>
        <linearGradient id={`${id}-gold`} x2="0.25" y2="1"><stop stopColor="#fff3a8"/><stop offset=".6" stopColor="#ffd754"/><stop offset="1" stopColor="#ffb12d"/></linearGradient>
        <radialGradient id={`${id}-halo`}><stop stopColor="#fff3a6" stopOpacity=".98"/><stop offset="1" stopColor="#fff6a2" stopOpacity="0"/></radialGradient>
        <path id={`${id}-twinkle`} d="M0-8Q1-1 6 0Q1 1 0 8Q-1 1-6 0Q-1-1 0-8Z"/>
        <g id={`${id}-pine`}><path d="M0 0V-31" stroke="#346a53" strokeWidth="2.5"/><path d="M0-48L10-26H6L14-10Q0-4-14-10L-6-26H-10Z" fill="#559a76"/><path d="M0-48L-10-26H-6L-14-10Q-8-7 0-7Z" fill="#397c68"/></g>
      </defs>
      {scene && <>
        <circle cx="149" cy="99" r="82" fill="var(--sun)" opacity=".69"/>
        <path d="M-33 209Q16 170 53 171T153 162Q194 163 226 138T315 126V222H-33Z" fill={`url(#${id}-hill)`}/>
        {sceneDays >= trees.days && (
          <g opacity=".95"><use href={`#${id}-pine`} transform="translate(278 145) scale(.87)"/><use href={`#${id}-pine`} transform="translate(267 149) scale(.56)"/><use href={`#${id}-pine`} transform="translate(41 176) scale(.55)"/></g>
        )}
        {sceneDays >= cabin.days && (
          <g stroke="#376558" strokeLinecap="round" strokeLinejoin="round" strokeWidth="1.5">
            <path d="M241 126V108H247V126" fill="#66927b"/><path d="M224 146V126L239 112L254 127V146Z" fill="#ffedbd"/>
            <path d="M220 127L238 109L257 126L254 129L238 115L223 130Z" fill="#468572"/><rect x="234" y="130" width="8" height="12" rx="2" fill="#ffc758"/>
            <path d="M243 101Q237 97 244 93T245 86" stroke="var(--sun)" fill="none" strokeWidth="3"/>
          </g>
        )}
        <path d="M38 210Q71 174 166 166Q218 134 296 139V215Z" fill="var(--low)"/>
        {sceneDays >= cabin.days && (
          <path d="M237 143Q211 152 237 160T240 173Q227 179 229 188" stroke="var(--sun)" fill="none" strokeWidth="5" opacity=".69"/>
        )}
        <g fill="var(--spark)"><use href={`#${id}-twinkle`} transform="translate(47 72) scale(1.4)"/><use href={`#${id}-twinkle`} transform="translate(212 49)"/><use href={`#${id}-twinkle`} transform="translate(78 25) scale(.8)"/><circle cx="42" cy="113" r="2.8"/><circle cx="199" cy="21" r="2"/><circle cx="229" cy="66" r="2.2"/></g>
        {sceneDays >= stars.days && (
          <g fill="var(--sun)"><use href={`#${id}-twinkle`} transform="translate(246 29) scale(1.2)"/><use href={`#${id}-twinkle`} transform="translate(59 128)"/><circle cx="23" cy="87" r="2"/><circle cx="223" cy="94" r="2.4"/></g>
        )}
        <ellipse cx="150" cy="189" rx="89" ry="10" fill="#28644d" opacity=".21"/>
      </>}
      <g className="comet-actor" stroke="#3c352e" strokeLinecap="round" strokeLinejoin="round" strokeWidth="3.1">
        <g className="comet-tail-motion">
          <path d="M157 166Q188 180 205 162C217 150 197 134 211 128C231 118 245 158 224 176C208 191 186 194 158 184Z" fill="#f5a65b"/>
          <path d="M211 144Q219 139 229 141C223 120 202 125 211 144Z" fill="#fff4d8" stroke="none"/>
          <path d="M209 155Q216 151 223 157M201 166Q209 166 211 175" fill="none" stroke="#c56b39" strokeWidth="4"/>
        </g>
        <path d="M96 115Q69 135 75 164Q62 174 73 186C80 191 100 188 108 186Q138 192 157 186C176 191 194 190 194 177Q194 168 186 163Q189 133 166 111Z" fill="#f5a65b"/>
        <ellipse cx="131" cy="162" rx="40" ry="25" stroke="none" fill="#fff4d8"/>
        <path d="M79 169C59 167 59 193 84 190C107 192 106 170 93 168Q85 165 79 169ZM163 169C147 175 155 193 175 190C203 191 200 166 181 168Q171 165 163 169Z" fill="#fff4d8"/>
        <path d="M76 188L77 184M84 188L85 184M169 188L168 184M177 188L177 184" fill="none" strokeWidth="1.8"/>
        <path d="M174 112Q199 101 213 112L203 119L211 126Q191 129 176 120Z" fill={SCARVES[scarf]}/>
        <path d="M90 105Q73 124 98 131Q131 141 171 130Q193 125 181 107Z" fill={SCARVES[scarf]}/>
        <path d="M89 120Q130 135 178 119" stroke="white" strokeOpacity=".45" fill="none" strokeWidth="2"/>
        <g className="comet-head-motion">
        <path d="M74 67Q69 49 79 30Q83 20 100 35L110 43Q133 37 151 43Q170 23 180 25Q188 28 189 65C210 97 189 121 134 122C82 124 51 104 74 67Z" fill="#fff4d8"/>
        <path d="M75 69Q71 51 81 30Q85 25 100 38L109 45Q122 42 130 43Q121 65 103 68Q86 70 75 81Z" fill="#f5a65b" stroke="none"/>
        <path d="M141 43Q145 44 152 45Q172 27 179 27Q187 34 187 68L190 76Q159 62 146 60Z" fill="#f5a65b" stroke="none"/>
        <path d="M82 58L85 36L102 51ZM161 51L178 35L181 59Z" fill="#f08e79" strokeWidth="2.1"/>
        <path d="M119 43L121 51M130 42L131 53M141 43L140 50" stroke="#cc7039" strokeWidth="3.5"/>
        <path d="M81 85L62 81M80 92L60 95M184 84L204 80M185 91L205 94" strokeWidth="2.2"/>
        <g stroke="none" fill="#fa9b7e" opacity=".7"><ellipse cx="94" cy="94" rx="9" ry="4.6"/><ellipse cx="168" cy="94" rx="9" ry="4.6"/></g>
        {mood === "sleep" || mood === "happy" || mood === "eat" || mood === "stretch" ? (
          <path d={mood !== "sleep" ? "M98 82Q105 71 112 82M149 82Q156 71 163 82" : "M98 81Q105 89 112 81M149 81Q156 89 163 81"} fill="none" />
        ) : (
          <g className="comet-gaze"><g className="comet-eyes" fill="#3c352e" stroke="none"><ellipse cx="105" cy="81" rx="5.2" ry="7.6"/><ellipse cx="156" cy="81" rx="5.2" ry="7.6"/><g fill="white"><circle cx="103.5" cy="78.5" r="1.8"/><circle cx="154.5" cy="78.5" r="1.8"/></g></g></g>
        )}
        <path d="M127 88Q131 87 135 88L131 92Z" fill="#e58067" strokeWidth="2"/><path d="M131 92C131 99 121 100 120 95M131 92C131 99 141 100 142 95" fill="none" strokeWidth="2.5"/>
        {accessory === "hat" && (
          <g transform="rotate(-9 130 36)">
            <path d="M93 39Q96 10 131 10Q165 10 169 39Z" fill={SCARVES[scarf]} />
            <circle cx="133" cy="8" r="5" fill="#ffcc56" />
            <rect x="89" y="34" width="85" height="13" rx="6" fill={SCARVES[scarf]} />
          </g>
        )}
        {accessory === "glasses" && (
          <g fill="none" stroke="#263842">
            <circle cx="104" cy="81" r="16" /><circle cx="157" cy="81" r="16" />
            <path d="M120 80Q131 74 141 80M88 78L75 72M173 78L187 72" />
          </g>
        )}
        </g>
        {mood === "alert" ? (
          <g stroke="#904f24">
            <rect x="95" y="124" width="73" height="54" rx="9" fill="#ffdc71" />
            <path d="M131 136V151M131 163V164" strokeWidth="6" />
          </g>
        ) : accessory === "laptop" || mood === "working" ? (
          <g stroke="#364966">
            <path d="M81 127H181L173 179H89Z" fill="#b6cfee" />
            <path d="M75 177H187Q187 185 179 185H83Q75 185 75 177Z" fill="#e2ebfa" />
            <path d="M131 139L135 149L145 153L135 157L131 167L127 157L117 153L127 149Z" fill="#fff3ac" stroke="none" />
          </g>
        ) : <>
          <circle cx="131" cy="149" r="51" fill={`url(#${id}-halo)`} stroke="none"/>
          <path d="M124 121Q131 105 139 122L146 134L163 137Q175 140 165 151L153 162L155 179Q155 191 144 185L131 178L116 185Q104 191 106 177L108 162L96 150Q87 139 101 137L117 134Z" fill={`url(#${id}-gold)`} stroke="#a85e26" strokeWidth="2.8"/>
          <path d="M124 134L131 122M117 142L106 144" fill="none" stroke="#fffae3" strokeWidth="3.6"/>
        </>}
        <g className="comet-paws"><path d="M87 137C100 130 112 138 111 148C109 160 94 163 83 152M173 137C161 130 149 138 150 148C152 160 167 163 179 152" fill="#fff4d8" strokeWidth="2.8"/>
        <path d="M106 143L110 142M106 150L110 150M151 142L155 143M151 150L155 150" fill="none" strokeWidth="1.8"/></g>
      </g>
      <g className="comet-props">
        {mood === "sleep" && <g className="comet-sleep-sign" fill="#7896aa" fontFamily="system-ui" fontWeight="700"><text x="192" y="67" fontSize="16">z</text><text x="207" y="49" fontSize="23">Z</text></g>}
        {mood === "happy" && <path className="comet-heart" d="M207 61C192 51 196 39 204 43Q207 45 210 42C219 39 225 51 207 61Z" fill="#ee8fa3"/>}
        {mood === "eat" && <g className="comet-fish" fill="#81b9c4" stroke="#4d8d9e" strokeWidth="1.4"><path d="M73 144Q87 128 101 144Q87 160 73 144L64 134V154Z"/><circle cx="95" cy="142" r="1.5" fill="#fff" stroke="none"/></g>}
        {mood === "play" && <g className="comet-ball"><circle cx="206" cy="174" r="12" fill="#efa36e"/><path d="M198 165Q211 175 199 184M215 168L198 178" fill="none" stroke="#ffe8bf" strokeWidth="2"/></g>}
        {mood === "working" && <g className="comet-thinking" fill="#559b8a"><circle cx="195" cy="56" r="3"/><circle cx="206" cy="50" r="3"/><circle cx="217" cy="45" r="3"/></g>}
      </g>
      {scene && (
        <g fill="var(--sun)"><use href={`#${id}-twinkle`} transform="translate(50 187) scale(.68)"/><use href={`#${id}-twinkle`} transform="translate(239 183) scale(.84)"/><circle cx="248" cy="179" r="2"/><circle cx="201" cy="194" r="1.6"/></g>
      )}
    </svg>
  );
}
